//! The PCH LAN's own bring-up, before the 8254x-style rings ([`crate::nic`]):
//! the MDIO semaphore shared with the Management Engine's firmware, leaving
//! the PHY's ultra-low-power (ULP) state, the MAC/PHY interconnect, the MAC
//! and PHY resets and the link — in the order the manuals describe, each
//! step bounded in time and its failure named.
//!
//! - **Semaphore** ([ICH SDM]): the host takes MDIO by setting
//!   EXTCNF_CTRL.SWFLAG and reading it back; it reads back set only once
//!   the firmware has let go. Only one host agent drives the device (this
//!   driver), so a flag already set when the driver starts was left by an
//!   earlier run of it that ended holding it: after a short wait it is
//!   cleared and the start goes on (the report says so).
//! - **Firmware** (FWSM): FW_VALID says a valid ME firmware runs;
//!   RSPCIPHY says it allows the host to reset the PHY (without it the
//!   PHY reset is skipped); ULP_CFG_DONE says the firmware put the PHY in
//!   ULP.
//! - **ULP** ([I217]–[I219]): a PHY left in ULP (by the operating system
//!   that shut down, or by the firmware in Sx) does not answer MDIO over
//!   the PCIe-based interconnect. With the firmware in charge
//!   (ULP_CFG_DONE), the host asks it to leave ULP through H2ME (ULP clear,
//!   ENFORCE_SETTINGS) and waits for ULP_CFG_DONE to clear. Without, and
//!   whenever the PHY still does not answer, the host cycles the PHY's
//!   power through LANPHYPC (the MAC's override of the PHY power control
//!   pin, driven low for at least 10 us) with the interconnect forced to
//!   SMBus, which also ends ULP; the PHY then comes up on SMBus. Then the
//!   PHY's ULP configuration (page 779, register 16) is cleared — its
//!   indication, the sticky mode and every entry option — and committed
//!   (START), so it does not fall back into ULP.
//! - **Interconnect** ([PCH], [I219]): in S0 the MAC and PHY talk over the
//!   PCIe-based interconnect, in Sx/S0ix over SMBus (SMLink0). Leaving
//!   SMBus forced on either side (CTRL_EXT.FORCE_SMBUS, the PHY's SMBus
//!   control on page 769 register 23) would keep the link off the PCIe
//!   interconnect, so both are cleared. K1, the PCIe interconnect's
//!   power-saving state, is left as the firmware configured it (Kumeran
//!   register 7) and reported.
//! - **Resets**: the MAC's (CTRL.RST, under the semaphore, then the NVM
//!   load: STATUS.LAN_INIT_DONE, which leaves the MAC address in RAR0);
//!   the PHY's (CTRL.PHY_RST pulsed under the semaphore, only if FWSM
//!   allows it), then its ID read back.
//! - **Link**: autonegotiation enabled and restarted on the PHY
//!   (BMCR), the MAC told to set link up (CTRL.SLU); speed and duplex reach
//!   the MAC from the PHY in band.

use crate::mdio;
use crate::regs::*;
use crate::{poll, Error, Hw};

/// How long the semaphore may stay held by someone else before the driver
/// decides it was left by an earlier run of itself.
pub const SEM_STALE_US: u64 = 100_000;
/// How long the firmware may keep MDIO before taking it fails.
pub const SEM_GRANT_US: u64 = 1_000_000;
/// How long the firmware may take to leave ULP after the host asks.
pub const ULP_EXIT_US: u64 = 2_500_000;
/// LANPHYPC driven low this long (the manuals' minimum is 10 us).
pub const LANPHYPC_LOW_US: u64 = 50;
/// How long the PHY may take to power up after LANPHYPC: CTRL_EXT.LPCD
/// where the MAC has it, else this whole wait.
pub const LANPHYPC_UP_US: u64 = 50_000;
/// How long the PHY may take to answer MDIO after a power cycle or reset.
pub const PHY_UP_US: u64 = 100_000;
/// CTRL.RST must clear within this.
pub const MAC_RESET_US: u64 = 100_000;
/// The NVM load after a MAC reset.
pub const INIT_DONE_US: u64 = 150_000;
/// How long CTRL.PHY_RST is held.
pub const PHY_RESET_HOLD_US: u64 = 100;

/// The MDIO semaphore held; released (SWFLAG cleared) when dropped.
pub struct Semaphore<'a, H: Hw + ?Sized> {
    hw: &'a H,
}

impl<'a, H: Hw + ?Sized> Semaphore<'a, H> {
    /// Take MDIO: SWFLAG must be clear (no other agent), then set it and
    /// read it back set (the firmware granted it).
    pub fn acquire(hw: &'a H) -> Result<Self, Error> {
        if !poll(hw, SEM_STALE_US, 100, |h| h.read32(EXTCNF_CTRL) & EXTCNF_CTRL_SWFLAG == 0) {
            return Err(Error::SemaphoreBusy);
        }
        let granted = poll(hw, SEM_GRANT_US, 1000, |h| {
            h.set_bits(EXTCNF_CTRL, EXTCNF_CTRL_SWFLAG);
            h.read32(EXTCNF_CTRL) & EXTCNF_CTRL_SWFLAG != 0
        });
        if !granted {
            return Err(Error::SemaphoreDenied);
        }
        Ok(Semaphore { hw })
    }
}

impl<H: Hw + ?Sized> Drop for Semaphore<'_, H> {
    fn drop(&mut self) {
        self.hw.clear_bits(EXTCNF_CTRL, EXTCNF_CTRL_SWFLAG);
    }
}

/// Whether the PHY reset was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhyReset {
    Done,
    /// FWSM.RSPCIPHY clear: the firmware blocks it.
    Blocked,
}

/// What the bring-up found and did, for the driver's log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// FWSM.FW_VALID: a valid ME firmware runs.
    pub firmware: bool,
    /// SWFLAG was set at the start (left by an earlier run) and cleared.
    pub stale_semaphore: bool,
    /// The firmware had the PHY in ULP and took it out on request.
    pub ulp_by_firmware: bool,
    /// The PHY's ULP configuration had ULP bits (its indication included)
    /// that the driver cleared.
    pub ulp_config: u16,
    /// The PHY did not answer at first and its power was cycled.
    pub power_cycled: bool,
    /// ... and the MAC reported the cycle done (CTRL_EXT.LPCD).
    pub lpcd_seen: bool,
    /// SMBus was forced (MAC or PHY side) and is no longer.
    pub smbus_unforced: bool,
    /// The PHY's identifier (registers 2, 3).
    pub phy_id: u32,
    /// STATUS.LAN_INIT_DONE after the MAC reset.
    pub init_done: bool,
    pub phy_reset: Option<PhyReset>,
    /// K1 enabled on the PCIe-based interconnect (Kumeran register 7).
    pub k1: bool,
}

impl core::fmt::Display for Report {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "PHY {:08x}, ME firmware {}, ULP {}, {}interconnect PCIe-based (SMBus {}), K1 {}, PHY reset {}, NVM {}{}",
            self.phy_id,
            if self.firmware { "present" } else { "absent" },
            match (self.ulp_by_firmware, self.ulp_config != 0) {
                (true, _) => "left by the firmware",
                (false, true) => "left by the host",
                (false, false) => "not set",
            },
            if self.power_cycled {
                if self.lpcd_seen { "PHY power-cycled (LANPHYPC, LPCD), " } else { "PHY power-cycled (LANPHYPC), " }
            } else {
                ""
            },
            if self.smbus_unforced { "unforced" } else { "not forced" },
            if self.k1 { "on" } else { "off" },
            match self.phy_reset {
                Some(PhyReset::Done) => "done",
                Some(PhyReset::Blocked) => "blocked by the firmware",
                None => "not tried",
            },
            if self.init_done { "loaded" } else { "load not reported" },
            if self.stale_semaphore { ", a stale MDIO semaphore cleared" } else { "" },
        )
    }
}

/// Bring the PCH LAN up to where the rings can start: the semaphore, ULP,
/// the interconnect, the resets and the link (see the module's notes).
/// On success the MAC address is in RAR0, as the NVM load left it.
pub fn bring_up<H: Hw + ?Sized>(hw: &H) -> Result<Report, Error> {
    let mut report = Report::default();
    let fwsm = hw.read32(FWSM);
    report.firmware = fwsm & FWSM_FW_VALID != 0;
    let reset_allowed = fwsm & FWSM_RSPCIPHY != 0;

    // A semaphore an earlier run left set.
    if hw.read32(EXTCNF_CTRL) & EXTCNF_CTRL_SWFLAG != 0
        && !poll(hw, SEM_STALE_US, 1000, |h| h.read32(EXTCNF_CTRL) & EXTCNF_CTRL_SWFLAG == 0)
    {
        hw.clear_bits(EXTCNF_CTRL, EXTCNF_CTRL_SWFLAG);
        report.stale_semaphore = true;
    }

    // ULP held by the firmware: ask it to leave.
    if report.firmware && fwsm & FWSM_ULP_CFG_DONE != 0 {
        firmware_ulp_exit(hw)?;
        report.ulp_by_firmware = true;
    }

    {
        let _sem = Semaphore::acquire(hw)?;
        // The PHY must answer; if not (ULP the firmware did not handle, or
        // the PHY powered down), cycle its power with SMBus forced.
        report.phy_id = match pch_phy_id(hw) {
            Ok(id) => id,
            Err(_) => {
                report.power_cycled = true;
                report.lpcd_seen = lanphypc_cycle(hw);
                wait_phy(hw)?
            }
        };
        // Leave ULP for good in the PHY, and the PCIe-based interconnect.
        let ulp = mdio::pch_read(hw, ULP_CONFIG1)?;
        if ulp & ULP_EXIT_CLEAR != 0 {
            report.ulp_config = ulp & ULP_EXIT_CLEAR;
            let cleared = ulp & !(ULP_EXIT_CLEAR | ULP_START);
            mdio::pch_write(hw, ULP_CONFIG1, cleared)?;
            mdio::pch_write(hw, ULP_CONFIG1, cleared | ULP_START)?;
        }
        report.smbus_unforced = unforce_smbus(hw)?;
    }

    // The MAC's reset, then the NVM load (the MAC address into RAR0).
    {
        let _sem = Semaphore::acquire(hw)?;
        hw.set_bits(CTRL, CTRL_RST);
        hw.delay_us(20);
        if !poll(hw, MAC_RESET_US, 100, |h| h.read32(CTRL) & CTRL_RST == 0) {
            return Err(Error::MacResetTimeout);
        }
        report.init_done = poll(hw, INIT_DONE_US, 1000, |h| h.read32(STATUS) & STATUS_LAN_INIT_DONE != 0);
    }
    // Interrupts off, whatever is pending cleared.
    hw.write32(IMC, 0xFFFF_FFFF);
    let _ = hw.read32(ICR);

    // The PHY's reset, if the firmware allows it.
    {
        let _sem = Semaphore::acquire(hw)?;
        if reset_allowed {
            hw.set_bits(CTRL, CTRL_PHY_RST);
            hw.delay_us(PHY_RESET_HOLD_US);
            hw.clear_bits(CTRL, CTRL_PHY_RST);
            report.phy_id = wait_phy(hw)?;
            report.phy_reset = Some(PhyReset::Done);
        } else {
            report.phy_reset = Some(PhyReset::Blocked);
        }
        // The MAC's reset left FORCE_SMBUS at its default; the PHY keeps
        // its own across a PHY reset: both looked at again.
        report.smbus_unforced |= unforce_smbus(hw)?;
        report.k1 = mdio::kumeran_read(hw, KMRN_K1_CONFIG) & KMRN_K1_ENABLE != 0;
        let bmcr = mdio::pch_read(hw, PAGE0_BMCR)?;
        mdio::pch_write(hw, PAGE0_BMCR, (bmcr | BMCR_ANENABLE | BMCR_ANRESTART) & !BMCR_RESET)?;
    }
    let ctrl = hw.read32(CTRL);
    hw.write32(CTRL, (ctrl | CTRL_SLU) & !(CTRL_PHY_RST | CTRL_LANPHYPC_OVERRIDE));
    Ok(report)
}

/// Ask the firmware to take the PHY out of ULP and wait until it says so.
fn firmware_ulp_exit<H: Hw + ?Sized>(hw: &H) -> Result<(), Error> {
    let h2me = hw.read32(H2ME);
    hw.write32(H2ME, (h2me & !H2ME_ULP) | H2ME_ENFORCE_SETTINGS);
    let done = poll(hw, ULP_EXIT_US, 10_000, |h| h.read32(FWSM) & FWSM_ULP_CFG_DONE == 0);
    hw.clear_bits(H2ME, H2ME_ENFORCE_SETTINGS);
    if done {
        Ok(())
    } else {
        Err(Error::UlpExitTimeout)
    }
}

/// Cycle the PHY's power through LANPHYPC, the interconnect forced to
/// SMBus first. True if the MAC reported the cycle done (LPCD).
fn lanphypc_cycle<H: Hw + ?Sized>(hw: &H) -> bool {
    hw.set_bits(CTRL_EXT, CTRL_EXT_FORCE_SMBUS);
    hw.delay_us(50);
    // LPCD is write-1-to-clear: clear an old one.
    let ext = hw.read32(CTRL_EXT);
    if ext & CTRL_EXT_LPCD != 0 {
        hw.write32(CTRL_EXT, ext);
    }
    let ctrl = hw.read32(CTRL);
    hw.write32(CTRL, (ctrl | CTRL_LANPHYPC_OVERRIDE) & !CTRL_LANPHYPC_VALUE);
    hw.delay_us(LANPHYPC_LOW_US);
    hw.clear_bits(CTRL, CTRL_LANPHYPC_OVERRIDE);
    poll(hw, LANPHYPC_UP_US, 1000, |h| h.read32(CTRL_EXT) & CTRL_EXT_LPCD != 0)
}

/// Wait for the PHY to answer with its ID after a power cycle or reset.
fn wait_phy<H: Hw + ?Sized>(hw: &H) -> Result<u32, Error> {
    let mut id = Err(Error::PhyInaccessible);
    poll(hw, PHY_UP_US, 5000, |h| {
        id = pch_phy_id(h);
        id.is_ok()
    });
    id.map_err(|_| Error::PhyInaccessible)
}

const PAGE0_BMCR: PhyReg = PhyReg { page: 0, reg: PHY_BMCR };

/// The PHY's identifier (page 0, registers 2 and 3), if it answers with
/// one.
pub fn pch_phy_id<H: Hw + ?Sized>(hw: &H) -> Result<u32, Error> {
    let hi = mdio::pch_read(hw, PhyReg { page: 0, reg: PHY_ID1 })?;
    let lo = mdio::pch_read(hw, PhyReg { page: 0, reg: PHY_ID2 })?;
    if hi == 0xFFFF || (hi == 0 && lo == 0) {
        return Err(Error::PhyInaccessible);
    }
    Ok((u32::from(hi) << 16) | u32::from(lo))
}

/// Clear SMBus forcing on both sides of the interconnect. True if either
/// was set.
fn unforce_smbus<H: Hw + ?Sized>(hw: &H) -> Result<bool, Error> {
    let mut was = false;
    let smb = mdio::pch_read(hw, CV_SMB_CTRL)?;
    if smb & CV_SMB_CTRL_FORCE_SMBUS != 0 {
        mdio::pch_write(hw, CV_SMB_CTRL, smb & !CV_SMB_CTRL_FORCE_SMBUS)?;
        was = true;
    }
    if hw.read32(CTRL_EXT) & CTRL_EXT_FORCE_SMBUS != 0 {
        hw.clear_bits(CTRL_EXT, CTRL_EXT_FORCE_SMBUS);
        was = true;
    }
    Ok(was)
}

/// Enable and restart autonegotiation on the PHY at MDIO address `phy`
/// (BMCR; an unpaged PHY such as the 82574L's).
pub fn restart_autoneg<H: Hw + ?Sized>(hw: &H, phy: u8) -> Result<(), Error> {
    let bmcr = mdio::read(hw, phy, PHY_BMCR)?;
    mdio::write(hw, phy, PHY_BMCR, (bmcr | BMCR_ANENABLE | BMCR_ANRESTART) & !BMCR_RESET)
}

/// The MAC address RAR0 holds (as the NVM load or the firmware left it),
/// if it holds one: address valid and not all zeros or ones.
pub fn rar0_mac<H: Hw + ?Sized>(hw: &H) -> Option<[u8; 6]> {
    let ral = hw.read32(RAL0);
    let rah = hw.read32(RAH0);
    let l = ral.to_le_bytes();
    let mac = [l[0], l[1], l[2], l[3], rah as u8, (rah >> 8) as u8];
    let valid = rah & RAH_AV != 0 && mac != [0; 6] && mac != [0xFF; 6] && mac[0] & 1 == 0;
    valid.then_some(mac)
}
