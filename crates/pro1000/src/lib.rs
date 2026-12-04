//! Intel PRO/1000 family logic shared by FREEHOLD's user-mode Ethernet
//! drivers: `E1000.EXE` (8254x, 82574L) and `I219.EXE` (the "PCH LAN": the
//! MAC integrated in Intel's chipsets since the 8 Series, with its PHY — an
//! I217, I218 or I219 — on the MAC/PHY interconnect and reached over MDIO).
//!
//! Written clean-room from Intel's public documentation, never from another
//! operating system's driver:
//!
//! - **[8254x SDM]** *PCI/PCI-X Family of Gigabit Ethernet Controllers
//!   Software Developer's Manual* (8254x; doc. 317453): the legacy receive
//!   and transmit descriptors, CTRL, STATUS, EERD, MDIC, RCTL, TCTL, TIPG,
//!   RAL/RAH, MTA, ICR/IMS/IMC.
//! - **[82574]** *Intel 82574 GbE Controller Family Datasheet* (doc.
//!   317694): its EERD layout, IVAR and the MSI-X causes, CTRL_EXT.
//! - **[ICH SDM]** *Intel I/O Controller Hub 8/9/10 and 82566/82567/82562V
//!   Software Developer's Manual* (doc. 316080): the chipset-integrated
//!   LAN MAC this family descends from — the extended configuration control
//!   register's MDIO software ownership flag (EXTCNF_CTRL.SWFLAG), the
//!   firmware semaphore/status register (FWSM), the Kumeran control
//!   register (KMRNCTRLSTA) and the MAC/PHY reset rules.
//! - **[I217] / [I218] / [I219]** *Intel Ethernet Connection I217 / I218 /
//!   I219 Datasheets* (I219: doc. 612523, rev. 2.x): the PHY — its MDIO
//!   address, page select, the ultra-low-power (ULP) configuration
//!   register, the SMBus control register, LANPHYPC power gating, and the
//!   two MAC/PHY interconnects (PCIe-based in S0, SMBus/SMLink0 in Sx and
//!   S0ix) with K1, the PCIe-based link's power-saving state.
//! - **[PCH]** *Intel 600 / 700 Series Chipset Family Platform Controller
//!   Hub Datasheet, Volume 1* (doc. 743835 for the 700 series): the
//!   integrated GbE controller and which interconnect serves which power
//!   state.
//!
//! Every hardware access goes through [`Hw`] (registers and time) and
//! [`Mem`] (DMA memory), which a driver implements over the runtime's
//! `Bar0`/`Dma` and the host tests over a register model, so the
//! sequences below are tested on the host, their timeouts and failures
//! included.
#![no_std]
#![forbid(unsafe_code)]

pub mod mdio;
pub mod nic;
pub mod pch;
pub mod regs;
#[cfg(feature = "rt")]
pub mod rt;

#[cfg(test)]
mod model;
#[cfg(test)]
mod tests;

/// A device's registers (BAR0, 32-bit accesses at byte offsets) and the
/// time a sequence needs: every delay and timeout here is measured with
/// [`Hw::now_us`], so a model can run them without waiting.
pub trait Hw {
    fn read32(&self, offset: u32) -> u32;
    fn write32(&self, offset: u32, value: u32);
    /// A monotonic clock, microseconds.
    fn now_us(&self) -> u64;
    /// Wait at least `us` microseconds.
    fn delay_us(&self, us: u64);

    fn set_bits(&self, offset: u32, bits: u32) {
        self.write32(offset, self.read32(offset) | bits);
    }
    fn clear_bits(&self, offset: u32, bits: u32) {
        self.write32(offset, self.read32(offset) & !bits);
    }
}

/// DMA memory the device reads and writes: its bus address and bytes.
pub trait Mem {
    fn phys(&self) -> u64;
    fn read_u32(&self, offset: usize) -> u32;
    fn write_u32(&self, offset: usize, value: u32);
    fn read(&self, offset: usize, buf: &mut [u8]);
    fn write(&self, offset: usize, data: &[u8]);
}

/// Poll `done` until it is true or `timeout_us` passed, `step_us` between
/// looks. True if it became true.
pub fn poll<H: Hw + ?Sized>(hw: &H, timeout_us: u64, step_us: u64, mut done: impl FnMut(&H) -> bool) -> bool {
    let t0 = hw.now_us();
    loop {
        if done(hw) {
            return true;
        }
        if hw.now_us().wrapping_sub(t0) >= timeout_us {
            // One last look: the wait may have been long because this
            // process was not running, not because the device was slow.
            return done(hw);
        }
        hw.delay_us(step_us);
    }
}

/// What went wrong in a sequence: each says which step and why, and is
/// printed as the driver's error line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// EXTCNF_CTRL.SWFLAG stayed set (another software agent holds MDIO).
    SemaphoreBusy,
    /// SWFLAG never read back set: the firmware (ME) kept MDIO.
    SemaphoreDenied,
    /// MDIC never said ready.
    MdioTimeout,
    /// MDIC said error: no PHY answered at that address.
    MdioError,
    /// The PHY never answered with an ID (all ones or zero), even after
    /// its power was cycled.
    PhyInaccessible,
    /// The firmware never confirmed leaving ULP (FWSM.ULP_CFG_DONE stayed set).
    UlpExitTimeout,
    /// CTRL.RST did not clear.
    MacResetTimeout,
    /// The PHY's software reset (BMCR bit 15) did not clear.
    PhyResetTimeout,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Error::SemaphoreBusy => "the MDIO semaphore (EXTCNF_CTRL.SWFLAG) stayed taken by another agent",
            Error::SemaphoreDenied => "the firmware (ME) did not give the MDIO semaphore (EXTCNF_CTRL.SWFLAG)",
            Error::MdioTimeout => "an MDIO access (MDIC) never completed",
            Error::MdioError => "an MDIO access (MDIC) failed: no PHY answered",
            Error::PhyInaccessible => "the PHY does not answer over MDIO, even after a LANPHYPC power cycle",
            Error::UlpExitTimeout => "the firmware (ME) did not take the PHY out of ultra-low-power mode (FWSM.ULP_CFG_DONE)",
            Error::MacResetTimeout => "the MAC did not come out of reset (CTRL.RST)",
            Error::PhyResetTimeout => "the PHY did not come out of its reset (BMCR)",
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}
