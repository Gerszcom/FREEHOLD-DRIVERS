//! MDIO through the MAC's MDI Control register (MDIC, [8254x SDM]): one
//! clause-22 read or write of a PHY register, then a wait for READY; ERROR
//! means no PHY answered. The PCH LAN's PHY has its registers on pages
//! ([I217]–[I219]): pages below 768 at MDIO address 2, the rest at address
//! 1, a page chosen by writing it (shifted left by 5) to register 31.
//!
//! On the PCH LAN, MDIO is shared with the Management Engine's firmware:
//! a caller holds the semaphore ([`crate::pch::Semaphore`]) around these.

use crate::regs::*;
use crate::{poll, Error, Hw};

/// How long one MDIO access may take. A clause-22 frame is 64 bits at the
/// MDC's ~2.5 MHz, ~26 us; the PCH LAN's goes over the interconnect.
pub const MDIC_TIMEOUT_US: u64 = 10_000;

/// Read PHY register `reg` at MDIO address `phy`.
pub fn read<H: Hw + ?Sized>(hw: &H, phy: u8, reg: u8) -> Result<u16, Error> {
    let cmd = (u32::from(reg & 0x1F) << MDIC_REG_SHIFT) | (u32::from(phy & 0x1F) << MDIC_PHY_SHIFT) | MDIC_OP_READ;
    let v = transact(hw, cmd)?;
    Ok(v as u16)
}

/// Write `value` to PHY register `reg` at MDIO address `phy`.
pub fn write<H: Hw + ?Sized>(hw: &H, phy: u8, reg: u8, value: u16) -> Result<(), Error> {
    let cmd = u32::from(value)
        | (u32::from(reg & 0x1F) << MDIC_REG_SHIFT)
        | (u32::from(phy & 0x1F) << MDIC_PHY_SHIFT)
        | MDIC_OP_WRITE;
    transact(hw, cmd).map(|_| ())
}

fn transact<H: Hw + ?Sized>(hw: &H, cmd: u32) -> Result<u32, Error> {
    hw.write32(MDIC, cmd);
    let mut last = 0;
    if !poll(hw, MDIC_TIMEOUT_US, 5, |h| {
        last = h.read32(MDIC);
        last & MDIC_READY != 0
    }) {
        return Err(Error::MdioTimeout);
    }
    if last & MDIC_ERROR != 0 {
        return Err(Error::MdioError);
    }
    Ok(last)
}

/// The MDIO address a PCH LAN PHY page is at.
pub fn pch_address(page: u16) -> u8 {
    if page >= PCH_HIGH_PAGES {
        PCH_PHY_ADDR_HIGH
    } else {
        PCH_PHY_ADDR
    }
}

/// Read a paged PCH LAN PHY register.
pub fn pch_read<H: Hw + ?Sized>(hw: &H, r: PhyReg) -> Result<u16, Error> {
    let phy = pch_address(r.page);
    write(hw, phy, PHY_PAGE_SELECT, r.page << PHY_PAGE_SHIFT)?;
    read(hw, phy, r.reg)
}

/// Write a paged PCH LAN PHY register.
pub fn pch_write<H: Hw + ?Sized>(hw: &H, r: PhyReg, value: u16) -> Result<(), Error> {
    let phy = pch_address(r.page);
    write(hw, phy, PHY_PAGE_SELECT, r.page << PHY_PAGE_SHIFT)?;
    write(hw, phy, r.reg, value)
}

/// The PHY's identifier (registers 2 and 3 at `phy`), if it answers with
/// one: all ones or all zeros mean nothing is there.
pub fn phy_id<H: Hw + ?Sized>(hw: &H, phy: u8) -> Result<u32, Error> {
    let hi = read(hw, phy, PHY_ID1)?;
    let lo = read(hw, phy, PHY_ID2)?;
    let id = (u32::from(hi) << 16) | u32::from(lo);
    if hi == 0xFFFF || (hi == 0 && lo == 0) {
        return Err(Error::PhyInaccessible);
    }
    Ok(id)
}

/// Read Kumeran register `offset` (the PCIe-based interconnect's own
/// registers, [ICH SDM]): write the offset with read enable, wait, read.
pub fn kumeran_read<H: Hw + ?Sized>(hw: &H, offset: u32) -> u16 {
    hw.write32(KMRNCTRLSTA, ((offset & 0x1F) << KMRN_OFFSET_SHIFT) | KMRN_REN);
    hw.delay_us(2);
    hw.read32(KMRNCTRLSTA) as u16
}
