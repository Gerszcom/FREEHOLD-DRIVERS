//! I219.EXE — a user-mode driver (D-127) for the Ethernet MAC Intel
//! integrates in its chipsets (the "PCH LAN") with its PHY, an Intel
//! Ethernet Connection I217, I218 or I219, on the MAC/PHY interconnect —
//! the built-in port of most Intel desktops and laptops since 2013, the
//! Lenovo ThinkCentre M70q Gen 3's included (Q670: 8086:1A1C I219-LM,
//! 1A1D I219-V). Written clean-room from Intel's public manuals (the
//! `pro1000` crate's documentation lists them).
//!
//! The PCH LAN's own bring-up is the `pro1000` crate's `pch` module: the
//! MDIO semaphore shared with the Management Engine's firmware
//! (EXTCNF_CTRL.SWFLAG, FWSM), the PHY out of its ultra-low-power state (by
//! the firmware on request, else by cycling its power through LANPHYPC),
//! the interconnect back on PCIe (SMBus unforced on both sides; K1 as the
//! firmware set it), the MAC reset and the NVM load (the MAC address in
//! RAR0), the PHY reset where the firmware allows it, and autonegotiation.
//! Then the 8254x-style rings, the interrupt and the loop E1000.EXE runs
//! too (`pro1000::nic`, `pro1000::rt`): every frame through the same code.
//!
//! QEMU has no PCH LAN. Given QEMU's 82574L (8086:10D3: a gate's catalog
//! line, never the image's), the driver runs what the two share — the MAC
//! reset, the MDIO semaphore, the PHY's ID and autonegotiation over MDIC
//! (the 82574L's PHY at MDIO address 1, unpaged), the MAC address, the
//! rings, the interrupt and the loop — so that path is proven end to end.
//! It needs no `unsafe`: every register access and every byte of DMA goes
//! through the checked wrappers in `freehold_rt::driver`.
#![no_std]
#![no_main]
#![forbid(unsafe_code)]

use freehold_rt::driver::{self, Bar0, Dma};
use freehold_rt::{println, Psp};
use pro1000::nic::{Nic, BUFFER_BYTES, RING_BYTES};
use pro1000::rt::{self, DmaMem, Regs};
use pro1000::{mdio, pch, regs, Error};

freehold_rt::program!(main);

/// The 82574L, on which the shared path is gated (QEMU's e1000e).
const I82574L: u16 = 0x10D3;
/// Its PHY's MDIO address.
const I82574L_PHY: u8 = 1;
/// How long a PCH LAN's link is waited for before its interface is
/// registered.
const LINK_WAIT_MS: u64 = 4000;

fn main(_psp: &Psp) -> u8 {
    let Some(dev) = driver::device() else {
        println!("I219: run by the driver system, not by hand.");
        return 1;
    };
    let name = match (dev.vendor, dev.device) {
        (0x8086, id) if regs::pch_lan_name(id).is_some() => regs::pch_lan_name(id).unwrap_or(""),
        (0x8086, I82574L) => "82574L, the path shared with the PCH LAN",
        _ => {
            println!("I219: {:04x}:{:04x} is not an Intel PCH LAN (I217/I218/I219).", dev.vendor, dev.device);
            return 1;
        }
    };
    let pch_lan = dev.device != I82574L;
    // The registers are BAR0, a memory BAR.
    if !dev.bars[0].is_some_and(|b| !b.io) {
        println!("I219: BAR0 is not a memory BAR.");
        return 1;
    }
    driver::enable();
    let Some(bar) = Bar0::map(0) else {
        println!("I219: cannot map the MAC's registers (BAR0).");
        return 1;
    };
    if bar.len() < 0x6000 {
        println!("I219: BAR0 is too small ({} bytes).", bar.len());
        return 1;
    }
    let Some(rings) = Dma::alloc(RING_BYTES) else {
        println!("I219: no memory for the descriptor rings.");
        return 1;
    };
    let Some(buffers) = Dma::alloc(BUFFER_BYTES) else {
        println!("I219: no memory for the frame buffers.");
        return 1;
    };
    let mut nic = Nic::new(Regs(bar), DmaMem(rings), DmaMem(buffers));
    println!(
        "I219: {:04x}:{:04x} ({}) at {:02x}:{:02x}.{}: bringing it up",
        dev.vendor, dev.device, name, dev.bus, dev.slot, dev.function
    );
    let mac = if pch_lan {
        match pch_lan_up(&nic) {
            Ok(mac) => mac,
            Err(e) => {
                println!("I219: {e}.");
                driver::status("not up: see the boot log");
                return 1;
            }
        }
    } else {
        match shared_path_up(&nic) {
            Ok(mac) => mac,
            Err(e) => {
                println!("I219: {e}.");
                return 1;
            }
        }
    };
    nic.start(mac);
    if pch_lan {
        // Autonegotiation on a real link takes a few seconds; the boot
        // waits for this driver's interface (5 s at most, D-229), so the
        // link is waited for here, 4 s at most, and AUTOEXEC.BAT's DHCP
        // finds it up. No cable: the link comes up later and the bridge
        // is told then.
        let t0 = freehold_rt::thread::monotonic_ns();
        while !nic.link_up() && freehold_rt::thread::monotonic_ns().wrapping_sub(t0) < LINK_WAIT_MS * 1_000_000 {
            freehold_rt::thread::sleep_ms(50);
        }
        let ms = freehold_rt::thread::monotonic_ns().wrapping_sub(t0) / 1_000_000;
        if nic.link_up() {
            println!("I219: link up after {ms} ms");
        } else {
            println!("I219: no link after {ms} ms (no cable, or the other end is off); going on");
        }
    }
    let irq = rt::take_interrupt();
    if let Some(kind) = irq {
        nic.enable_interrupts(kind);
    }
    let link = nic.link_up();
    driver::net(mac, link);
    rt::status(link, irq);
    println!(
        "I219: {:04x}:{:04x} at {:02x}:{:02x}.{} up, MAC {}, link {}, {}",
        dev.vendor, dev.device, dev.bus, dev.slot, dev.function,
        rt::mac_text(mac),
        if link { "up" } else { "down (autonegotiating)" },
        rt::how(irq)
    );
    rt::run(&mut nic, mac, irq, link)
}

/// The PCH LAN: its bring-up, then the MAC address the NVM load left in
/// RAR0.
fn pch_lan_up(nic: &Nic<Regs, DmaMem>) -> Result<[u8; 6], &'static str> {
    let hw = &nic.regs;
    let fwsm = pro1000::Hw::read32(hw, regs::FWSM);
    let ext = pro1000::Hw::read32(hw, regs::EXTCNF_CTRL);
    println!("I219: firmware status FWSM {fwsm:08x}, EXTCNF_CTRL {ext:08x}");
    let report = pch::bring_up(hw).map_err(Error::message)?;
    println!("I219: {report}");
    let mac = pch::rar0_mac(hw).ok_or("no MAC address in RAR0 (the NVM load did not leave one)")?;
    nic.link_on(false);
    Ok(mac)
}

/// The 82574L: the MAC reset, the MDIO semaphore, the PHY over MDIC, the
/// MAC address; what the PCH LAN shares with it.
fn shared_path_up(nic: &Nic<Regs, DmaMem>) -> Result<[u8; 6], &'static str> {
    nic.reset().map_err(Error::message)?;
    let hw = &nic.regs;
    let (id, bmcr) = {
        let _sem = pch::Semaphore::acquire(hw).map_err(Error::message)?;
        let id = mdio::phy_id(hw, I82574L_PHY).map_err(Error::message)?;
        pch::restart_autoneg(hw, I82574L_PHY).map_err(Error::message)?;
        let bmcr = mdio::read(hw, I82574L_PHY, regs::PHY_BMCR).map_err(Error::message)?;
        (id, bmcr)
    };
    let held = pro1000::Hw::read32(hw, regs::EXTCNF_CTRL) & regs::EXTCNF_CTRL_SWFLAG != 0;
    println!(
        "I219: MDIO semaphore taken and {}, PHY {id:08x} at MDIO address {I82574L_PHY}, autonegotiation restarted (BMCR {bmcr:04x})",
        if held { "NOT released" } else { "released" }
    );
    nic.link_on(true);
    Ok(nic.read_mac(true))
}
