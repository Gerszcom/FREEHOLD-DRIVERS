//! The 8254x-style MAC set-up and descriptor rings every member of the
//! family shares ([8254x SDM]; the 82574L and the PCH LAN keep queue 0 at
//! the same registers, with the legacy descriptors when RFCTL.EXTEN and
//! the transmit DEXT bit are clear): receive address 0, the multicast
//! table, 64 receive and 64 transmit descriptors of 16 bytes in one page,
//! 2 KiB buffers, the interrupt causes, and the turn that moves frames
//! between the rings and the stack. Moved here from E1000.EXE (1.2.0) so
//! I219.EXE runs the same code.

use crate::regs::*;
use crate::{poll, Error, Hw, Mem};

/// 64 frames each way: a 64 KiB TCP window arrives in bursts of ~45
/// frames between two polls (FREEHOLD D-208).
pub const RING_LEN: usize = 64;
pub const BUF_SIZE: usize = 2048;
/// The ring page: receive descriptors, then transmit descriptors.
pub const RING_BYTES: usize = 4096;
const RX_DESC: usize = 0x000;
const TX_DESC: usize = 0x800;
/// The buffers: RING_LEN receive, then RING_LEN transmit.
pub const BUFFER_BYTES: usize = 2 * RING_LEN * BUF_SIZE;
pub const MAX_FRAME: usize = 1514;

const DESC_DD: u8 = 1;
const TX_EOP: u8 = 1 << 0;
const TX_IFCS: u8 = 1 << 1;
const TX_RS: u8 = 1 << 3;

/// The interrupt the driver was given (the runtime's kinds).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Irq {
    MsiX,
    Msi,
    Intx,
}

/// Where frames go and come from: the network bridge.
pub trait Stack {
    /// A frame received.
    fn rx(&mut self, frame: &[u8]);
    /// The next frame queued to send, into `buf`; 0 when none.
    fn tx(&mut self, buf: &mut [u8]) -> usize;
}

pub struct Nic<H: Hw, M: Mem> {
    pub regs: H,
    rings: M,
    buffers: M,
    rx_head: usize,
    tx_tail: usize,
}

impl<H: Hw, M: Mem> Nic<H, M> {
    /// `rings` must be [`RING_BYTES`], `buffers` [`BUFFER_BYTES`].
    pub fn new(regs: H, rings: M, buffers: M) -> Self {
        Nic { regs, rings, buffers, rx_head: 0, tx_tail: 0 }
    }

    fn rx_buf(&self, i: usize) -> u64 {
        self.buffers.phys() + (i * BUF_SIZE) as u64
    }

    fn tx_buf(&self, i: usize) -> u64 {
        self.buffers.phys() + ((RING_LEN + i) * BUF_SIZE) as u64
    }

    /// A 16-byte descriptor at `at` in the ring page: buffer address, then
    /// the second quadword (`hi`, low dword first).
    fn put_desc(&self, at: usize, addr: u64, lo: u32, hi: u32) {
        self.rings.write_u32(at, addr as u32);
        self.rings.write_u32(at + 4, (addr >> 32) as u32);
        self.rings.write_u32(at + 8, lo);
        self.rings.write_u32(at + 12, hi);
    }

    /// EEPROM word `word`: through EERD laid out as the 82574L's (address
    /// at bit 2, done at bit 1) when `extended`, else as the 8254x's
    /// (address at bit 8, done at bit 4); start is bit 0 in both.
    fn eeprom_read_as(&self, word: u8, extended: bool) -> Option<u16> {
        let (shift, done) = if extended { (2, 1 << 1) } else { (8, 1 << 4) };
        self.regs.write32(EERD, (u32::from(word) << shift) | 1);
        for _ in 0..100_000 {
            let v = self.regs.read32(EERD);
            if v & done != 0 {
                return Some((v >> 16) as u16);
            }
        }
        None
    }

    /// EEPROM word `word`, the card's own layout first (`extended`: an
    /// 82574L), then the other.
    fn eeprom_read(&self, word: u8, extended: bool) -> Option<u16> {
        self.eeprom_read_as(word, extended).or_else(|| self.eeprom_read_as(word, !extended))
    }

    /// The MAC the firmware loaded into receive address 0, or else the
    /// EEPROM's first three words (8254x, 82574L).
    pub fn read_mac(&self, extended: bool) -> [u8; 6] {
        let ral = self.regs.read32(RAL0);
        let rah = self.regs.read32(RAH0);
        if rah & RAH_AV != 0 && (ral != 0 || rah & 0xFFFF != 0) {
            let l = ral.to_le_bytes();
            return [l[0], l[1], l[2], l[3], rah as u8, (rah >> 8) as u8];
        }
        let mut mac = [0u8; 6];
        for i in 0..3 {
            let w = self.eeprom_read(i as u8, extended).unwrap_or(0);
            mac[2 * i] = w as u8;
            mac[2 * i + 1] = (w >> 8) as u8;
        }
        mac
    }

    pub fn link_up(&self) -> bool {
        self.regs.read32(STATUS) & STATUS_LU != 0
    }

    /// The 8254x/82574L reset: CTRL.RST, which clears itself; then
    /// interrupts off and whatever was pending cleared.
    pub fn reset(&self) -> Result<(), Error> {
        let r = &self.regs;
        r.write32(CTRL, r.read32(CTRL) | CTRL_RST);
        if !poll(r, 100_000, 10, |h| h.read32(CTRL) & CTRL_RST == 0) {
            return Err(Error::MacResetTimeout);
        }
        r.write32(IMC, 0xFFFF_FFFF);
        let _ = r.read32(ICR);
        Ok(())
    }

    /// Set the link up (with auto speed detection where `asde`; never a
    /// PHY reset or VLAN mode).
    pub fn link_on(&self, asde: bool) {
        let r = &self.regs;
        let ctrl = r.read32(CTRL);
        let ctrl = (ctrl | CTRL_SLU) & !(1 << 3) & !(1 << 7) & !CTRL_PHY_RST;
        r.write32(CTRL, if asde { ctrl | CTRL_ASDE } else { ctrl });
    }

    /// Receive address 0 = `mac`, valid; no multicast table entries; both
    /// rings set up and handed to the card; transmit and receive on
    /// (broadcast, all multicast, 2 KiB buffers, CRC stripped).
    pub fn start(&mut self, mac: [u8; 6]) {
        let r = &self.regs;
        r.write32(RAL0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        r.write32(RAH0, u32::from(mac[4]) | (u32::from(mac[5]) << 8) | RAH_AV);
        for i in 0..128 {
            r.write32(MTA + i * 4, 0);
        }
        // Receive ring: every descriptor owns a buffer, all handed to the
        // card (tail = last).
        for i in 0..RING_LEN {
            self.put_desc(RX_DESC + i * 16, self.rx_buf(i), 0, 0);
        }
        let r = &self.regs;
        let rx = self.rings.phys() + RX_DESC as u64;
        r.write32(RDBAL, rx as u32);
        r.write32(RDBAH, (rx >> 32) as u32);
        r.write32(RDLEN, (RING_LEN * 16) as u32);
        r.write32(RDH, 0);
        r.write32(RDT, (RING_LEN - 1) as u32);
        self.rx_head = 0;
        // Transmit ring: empty, every slot's status DD (free).
        for i in 0..RING_LEN {
            self.put_desc(TX_DESC + i * 16, self.tx_buf(i), 0, u32::from(DESC_DD));
        }
        let r = &self.regs;
        let tx = self.rings.phys() + TX_DESC as u64;
        r.write32(TDBAL, tx as u32);
        r.write32(TDBAH, (tx >> 32) as u32);
        r.write32(TDLEN, (RING_LEN * 16) as u32);
        r.write32(TDH, 0);
        r.write32(TDT, 0);
        self.tx_tail = 0;
        r.write32(TIPG, 10 | (8 << 10) | (6 << 20));
        r.write32(TCTL, TCTL_EN | TCTL_PSP | TCTL_CT | TCTL_COLD);
        r.write32(RCTL, RCTL_EN | RCTL_BAM | RCTL_MPE | RCTL_SECRC);
    }

    /// Unmask the causes the driver wakes for, on the interrupt it was
    /// given: on MSI-X each aimed at entry 0, on MSI and INTx the classic
    /// causes. Whatever was pending is cleared.
    pub fn enable_interrupts(&self, kind: Irq) {
        let r = &self.regs;
        let causes = match kind {
            Irq::MsiX => {
                r.write32(CTRL_EXT, r.read32(CTRL_EXT) | CTRL_EXT_PBA_SUPPORT);
                r.write32(IVAR, IVAR_ALL_TO_ENTRY_0);
                ICR_RXQ0 | ICR_TXQ0 | ICR_OTHER | ICR_LSC
            }
            Irq::Msi | Irq::Intx => ICR_RXT0 | ICR_TXDW | ICR_LSC | ICR_RXDMT0 | ICR_RXO,
        };
        self.acknowledge();
        r.write32(IMS, causes);
    }

    /// Clear the causes the card raised, so the next one interrupts again:
    /// read ICR and write back what it held (on MSI-X reading alone does
    /// not clear it; without, the read did and the write changes nothing).
    pub fn acknowledge(&self) {
        let icr = self.regs.read32(ICR);
        if icr != 0 {
            self.regs.write32(ICR, icr);
        }
    }

    /// Hand the stack every frame the card has received (a ring's worth at
    /// most per turn).
    pub fn drain_receive(&mut self, stack: &mut impl Stack, scratch: &mut [u8; BUF_SIZE]) {
        for _ in 0..RING_LEN {
            let at = RX_DESC + self.rx_head * 16;
            // Second quadword: length (16), checksum (16), status (8),
            // errors (8), special (16).
            let w2 = self.rings.read_u32(at + 8);
            let w3 = self.rings.read_u32(at + 12);
            if (w3 as u8) & DESC_DD == 0 {
                return;
            }
            let len = (w2 & 0xFFFF) as usize;
            let errors = (w3 >> 8) as u8;
            if errors == 0 && (14..=MAX_FRAME).contains(&len) {
                self.buffers.read(self.rx_head * BUF_SIZE, &mut scratch[..len]);
                stack.rx(&scratch[..len]);
            }
            // Give the descriptor back and advance.
            self.rings.write_u32(at + 8, 0);
            self.rings.write_u32(at + 12, 0);
            self.regs.write32(RDT, self.rx_head as u32);
            self.rx_head = (self.rx_head + 1) % RING_LEN;
        }
    }

    /// Give the card every frame the stack has queued, while the transmit
    /// ring has a free slot. A frame is taken from the stack only once a
    /// slot is free for it, so none is lost to a full ring.
    pub fn send_queued(&mut self, stack: &mut impl Stack, scratch: &mut [u8; BUF_SIZE]) {
        let mut sent = false;
        for _ in 0..RING_LEN {
            let at = TX_DESC + self.tx_tail * 16;
            if (self.rings.read_u32(at + 12) as u8) & DESC_DD == 0 {
                break; // the card has not finished with this slot: ring full
            }
            let len = stack.tx(&mut scratch[..MAX_FRAME]);
            if len == 0 {
                break;
            }
            self.buffers.write((RING_LEN + self.tx_tail) * BUF_SIZE, &scratch[..len]);
            // Length, CSO 0, command EOP|IFCS|RS; status 0 (not done).
            let cmd = TX_EOP | TX_IFCS | TX_RS;
            self.put_desc(at, self.tx_buf(self.tx_tail), (len as u32) | (u32::from(cmd) << 24), 0);
            self.tx_tail = (self.tx_tail + 1) % RING_LEN;
            sent = true;
        }
        if sent {
            self.regs.write32(TDT, self.tx_tail as u32);
        }
    }
}
