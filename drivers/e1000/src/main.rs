//! E1000.EXE — a user-mode driver (D-127) for Intel's PRO/1000 Ethernet
//! controllers that share the 8254x legacy descriptor format: the 82540EM
//! QEMU calls `e1000`, the 82544GC and 82545EM, the 82541, and the 82574L
//! (QEMU's `e1000e`). It is the kernel's built-in e1000 driver moved out of
//! the kernel (DIRECTION.md Stage 16, part 2 of the drivers task): the same
//! rings, the same register sequence, now an ordinary FREEHOLD program given
//! this one device. It reaches the card's registers through its memory BAR
//! mapped with `DRIVER_MAP`, its rings and buffers through `DRIVER_DMA`
//! memory, and the stack through the network bridge (`DRIVER_NET`, `_RX`,
//! `_TX`). It needs no `unsafe`: every register access and every byte of DMA
//! goes through the checked wrappers in `freehold_rt::driver`.
//!
//! Each turn of the loop hands the stack every frame received and gives the
//! card every frame the stack queued that the transmit ring has room for.
//! Between turns it sleeps in `DRIVER_WAIT` (D-242). A card with MSI-X (the
//! 82574L) or MSI is given its interrupt (D-250): on MSI-X every cause —
//! receive queue 0, transmit queue 0 and "other" (the link) — is aimed at
//! entry 0 through IVAR; the driver sleeps until the card interrupts or the
//! stack queues a frame, a second at most, and clears the causes it woke
//! for (ICR, written back) before it looks at the rings. A card with
//! neither (the 8254x QEMU offers) takes its INTx line where the firmware's
//! routing of it is known (FREEHOLD D-278): the classic causes, as on MSI,
//! and the same clearing of ICR on every wake before the rings — which is
//! what a level-triggered, shared line asks of it. Without that, it is
//! polled every millisecond, as the built-in polled it (D-049), its
//! interrupts masked.
//!
//! The 82574L's EEPROM read register (EERD) has its address at bit 2 and
//! its done bit at bit 1, where the 8254x's are at bit 8 and bit 4; both
//! are tried, the card's own first.
//!
//! Since 1.3.0 the rings, the MAC set-up, the interrupt causes and the loop
//! are the `pro1000` crate's (crates/pro1000), shared with I219.EXE (the
//! PCH LAN); the sequence on the card is 1.2.0's, unchanged.
#![no_std]
#![no_main]
#![forbid(unsafe_code)]

use freehold_rt::driver::{self, Bar0, Dma};
use freehold_rt::{println, Psp};
use pro1000::nic::{Nic, BUFFER_BYTES, RING_BYTES};
use pro1000::rt::{self, DmaMem, Regs};

freehold_rt::program!(main);

fn main(_psp: &Psp) -> u8 {
    let Some(dev) = driver::device() else {
        println!("E1000: run by the driver system, not by hand.");
        return 1;
    };
    // The registers are BAR0, a memory BAR.
    if !dev.bars[0].is_some_and(|b| !b.io) {
        println!("E1000: BAR0 is not a memory BAR.");
        return 1;
    }
    driver::enable();
    let Some(regs) = Bar0::map(0) else {
        println!("E1000: cannot map the card's registers (BAR0).");
        return 1;
    };
    if regs.len() < 0x6000 {
        println!("E1000: BAR0 is too small ({} bytes).", regs.len());
        return 1;
    }
    let Some(rings) = Dma::alloc(RING_BYTES) else {
        println!("E1000: no memory for the descriptor rings.");
        return 1;
    };
    let Some(buffers) = Dma::alloc(BUFFER_BYTES) else {
        println!("E1000: no memory for the frame buffers.");
        return 1;
    };
    let mut nic = Nic::new(Regs(regs), DmaMem(rings), DmaMem(buffers));
    // The 82574L (8086:10D3) has the newer EEPROM read layout.
    let extended = dev.vendor == 0x8086 && dev.device == 0x10D3;
    // Reset the card and bring it up: the built-in's sequence. Link up,
    // auto speed detection; no PHY reset, no VLAN mode.
    if let Err(e) = nic.reset() {
        println!("E1000: {e}.");
        return 1;
    }
    nic.link_on(true);
    let mac = nic.read_mac(extended);
    nic.start(mac);
    // The card's interrupt (D-242, D-250): MSI-X on the 82574L, MSI where
    // a card has only that; neither on the 8254x QEMU offers: its INTx line
    // (D-278), else polled.
    let irq = rt::take_interrupt();
    if let Some(kind) = irq {
        nic.enable_interrupts(kind);
    }
    let link = nic.link_up();
    driver::net(mac, link);
    rt::status(link, irq);
    println!(
        "E1000: {:04x}:{:04x} at {:02x}:{:02x}.{} up, MAC {}, link {}, {}",
        dev.vendor, dev.device, dev.bus, dev.slot, dev.function,
        rt::mac_text(mac),
        if link { "up" } else { "down" },
        rt::how(irq)
    );
    rt::run(&mut nic, mac, irq, link)
}
