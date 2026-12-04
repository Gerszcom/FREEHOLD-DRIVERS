//! The drivers' side (feature `rt`): the crate's traits over FREEHOLD's
//! runtime — registers through the mapped BAR0, DMA memory, time through
//! the monotonic clock — the network bridge as the [`Stack`], and the loop
//! E1000.EXE and I219.EXE share once their card is up. No `unsafe`: every
//! access goes through the runtime's checked wrappers.

extern crate alloc;

use crate::nic::{Irq, Nic, Stack, BUF_SIZE};
use crate::{Hw, Mem};
use freehold_rt::driver::{self, Bar0, Dma};
use freehold_rt::thread;

/// The card's registers: its BAR0, mapped with `DRIVER_MAP`.
pub struct Regs(pub Bar0);

impl Hw for Regs {
    fn read32(&self, offset: u32) -> u32 {
        self.0.read32(offset)
    }
    fn write32(&self, offset: u32, value: u32) {
        self.0.write32(offset, value)
    }
    fn now_us(&self) -> u64 {
        thread::monotonic_ns() / 1000
    }
    fn delay_us(&self, us: u64) {
        if us >= 2000 {
            // Long waits sleep (the scheduler's tick is a millisecond).
            thread::sleep_ms(us / 1000);
            return;
        }
        let t0 = thread::monotonic_ns();
        while thread::monotonic_ns().wrapping_sub(t0) < us * 1000 {
            core::hint::spin_loop();
        }
    }
}

/// `DRIVER_DMA` memory.
pub struct DmaMem(pub Dma);

impl Mem for DmaMem {
    fn phys(&self) -> u64 {
        self.0.phys()
    }
    fn read_u32(&self, offset: usize) -> u32 {
        self.0.read_u32(offset)
    }
    fn write_u32(&self, offset: usize, value: u32) {
        self.0.write_u32(offset, value)
    }
    fn read(&self, offset: usize, buf: &mut [u8]) {
        self.0.read(offset, buf)
    }
    fn write(&self, offset: usize, data: &[u8]) {
        self.0.write(offset, data)
    }
}

/// The network bridge (`DRIVER_NET_RX`, `_TX`).
pub struct Bridge;

impl Stack for Bridge {
    fn rx(&mut self, frame: &[u8]) {
        driver::rx(frame)
    }
    fn tx(&mut self, buf: &mut [u8]) -> usize {
        driver::tx(buf)
    }
}

/// The device's interrupt (D-242, D-278): MSI-X, MSI, its INTx line where
/// the firmware's routing is known; `None`: polled.
pub fn take_interrupt() -> Option<Irq> {
    driver::interrupts_or_intx().map(|k| match k {
        driver::Interrupt::MsiX => Irq::MsiX,
        driver::Interrupt::Msi => Irq::Msi,
        driver::Interrupt::Intx => Irq::Intx,
    })
}

/// "interrupts (MSI-X)", ... or "polled", for the status and log lines.
pub fn how(irq: Option<Irq>) -> &'static str {
    match irq {
        Some(Irq::MsiX) => "interrupts (MSI-X)",
        Some(Irq::Msi) => "interrupts (MSI)",
        Some(Irq::Intx) => "interrupts (INTx)",
        None => "polled",
    }
}

/// The driver's status line: link up or down, and how it is woken.
pub fn status(link: bool, irq: Option<Irq>) {
    let mut line = alloc::string::String::from(if link { "link up, " } else { "link down, " });
    line.push_str(how(irq));
    driver::status(&line);
}

/// A MAC address as `aa:bb:cc:dd:ee:ff`.
pub fn mac_text(mac: [u8; 6]) -> alloc::string::String {
    alloc::format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// How long the driver sleeps with interrupts, at most: the link's state
/// is looked at then too (a link change also interrupts).
pub const IDLE_MS: u64 = 1000;

/// The loop, once the card is up and registered: each turn hands the stack
/// every frame received and gives the card every frame the stack queued
/// that the transmit ring has room for. Between turns it sleeps in
/// `DRIVER_WAIT` (D-242): with an interrupt until the card interrupts or
/// the stack queues a frame, a second at most, clearing the causes it woke
/// for (ICR, written back) before it looks at the rings; without, a
/// millisecond (polled, as the built-in was, D-049). The link's state is
/// looked at when the card interrupted or a second passed (polled: about
/// four times a second) and the bridge told when it changes.
pub fn run(nic: &mut Nic<Regs, DmaMem>, mac: [u8; 6], irq: Option<Irq>, mut link: bool) -> ! {
    let mut scratch = [0u8; BUF_SIZE];
    let mut turns: u32 = 0;
    let mut events = driver::Events::default();
    let mut stack = Bridge;
    loop {
        if irq.is_some() && (events.interrupt || events.timed_out()) {
            // Clear first: a frame written back after this interrupts anew
            // (and, once a second, whatever slipped past an interrupt).
            nic.acknowledge();
        }
        nic.drain_receive(&mut stack, &mut scratch);
        nic.send_queued(&mut stack, &mut scratch);
        turns = turns.wrapping_add(1);
        let look = if irq.is_some() { !events.work || events.interrupt } else { turns.is_multiple_of(256) };
        if look {
            let now = nic.link_up();
            if now != link {
                link = now;
                driver::net(mac, link);
                status(link, irq);
            }
        }
        events = driver::wait(if irq.is_some() { IDLE_MS } else { 1 });
    }
}
