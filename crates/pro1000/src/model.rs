//! A register model of the PCH LAN (MAC + PHY + the ME's firmware), for
//! the host tests: built from the same manuals as the driver (see the
//! crate's documentation), as behaviour rather than code. Time is
//! simulated: every register access takes a microsecond, `delay_us`
//! advances the clock, so a sequence's timeouts run without waiting.
//!
//! What it models:
//! - MDIC: an access to a PHY that is powered, out of ULP, out of reset
//!   and up completes READY; to an address with no PHY, or to a PHY that
//!   cannot answer, READY|ERROR; `mdic_stuck` never completes. The PHY at
//!   address 2 holds pages below 768, at address 1 the rest; register 31
//!   selects the page (shifted by 5).
//! - EXTCNF_CTRL.SWFLAG: reads back set only when the firmware is not
//!   holding MDIO (`fw_holds_until`, in simulated us; `u64::MAX` = never
//!   lets go).
//! - FWSM / H2ME: FW_VALID, RSPCIPHY, ULP_CFG_DONE; ULP clear with
//!   ENFORCE_SETTINGS starts the firmware's ULP exit, done after
//!   `fw_ulp_exit_us` (`None`: never).
//! - CTRL.LANPHYPC: override with value 0 powers the PHY down; releasing
//!   the override after at least 10 us powers it up (out of ULP, its ULP
//!   indication set if it was in ULP, SMBus forced on its side as it comes
//!   up on SMBus) `phy_power_up_us` later, CTRL_EXT.LPCD then set where
//!   `has_lpcd`.
//! - CTRL.RST: clears after 50 us (`mac_reset_stuck`: never), the NVM load
//!   then sets STATUS.LAN_INIT_DONE and RAR0; CTRL_EXT.FORCE_SMBUS back to 0.
//! - CTRL.PHY_RST: the PHY in reset while set (ignored if FWSM.RSPCIPHY is
//!   clear); up `phy_reset_up_us` after it is released.
//! - BMCR: RESET and ANRESTART self-clear; restarting autonegotiation
//!   brings the link up 100 ms later (STATUS.LU, BMSR).
//!
//! `violations` records anything a correct driver must not do: an MDIC
//! access, CTRL.RST or CTRL.PHY_RST without holding SWFLAG, a LANPHYPC
//! pulse shorter than 10 us, a LANPHYPC cycle without SMBus forced.

extern crate std;

use crate::regs::*;
use crate::Hw;
use core::cell::RefCell;
use std::collections::BTreeMap;
use std::string::String;
use std::vec::Vec;

pub const NVM_MAC: [u8; 6] = [0x00, 0x1B, 0x21, 0xAB, 0xCD, 0xEF];
pub const PHY_ID: (u16, u16) = (0x0154, 0x0AB0);

pub struct State {
    pub now: u64,
    pub regs: BTreeMap<u32, u32>,
    // The firmware.
    pub fw_valid: bool,
    pub rspciphy: bool,
    pub fw_ulp: bool,
    pub fw_ulp_exit_us: Option<u64>,
    fw_exit_at: Option<u64>,
    pub fw_holds_until: u64,
    pub swflag: bool,
    // The PHY.
    pub phy_present: bool,
    pub phy_powered: bool,
    pub phy_ulp: bool,
    phy_in_reset: bool,
    phy_up_at: u64,
    pub phy_power_up_us: u64,
    pub phy_reset_up_us: u64,
    pub has_lpcd: bool,
    lpcd: bool,
    lanphypc_low_at: Option<u64>,
    pub phy: BTreeMap<(u16, u8), u16>,
    page: [u16; 2],
    pub link_at: Option<u64>,
    // The MAC.
    pub mdic_stuck: bool,
    pub mac_reset_stuck: bool,
    mac_reset_done_at: Option<u64>,
    init_done_at: Option<u64>,
    pub k1: bool,
    // What happened.
    pub mac_resets: u32,
    pub phy_resets: u32,
    pub power_cycles: u32,
    pub autoneg_restarts: u32,
    pub ulp_commits: Vec<u16>,
    pub violations: Vec<String>,
}

pub struct Model {
    pub s: RefCell<State>,
}

impl Model {
    /// A PCH LAN as a cold boot leaves it: PHY up and answering, no ME
    /// firmware, nothing in ULP, RAR0 not loaded until a MAC reset.
    pub fn new() -> Model {
        let mut phy = BTreeMap::new();
        phy.insert((0, PHY_ID1), PHY_ID.0);
        phy.insert((0, PHY_ID2), PHY_ID.1);
        phy.insert((0, PHY_BMCR), BMCR_ANENABLE);
        phy.insert((0, PHY_BMSR), 0x7949);
        Model {
            s: RefCell::new(State {
                now: 0,
                regs: BTreeMap::new(),
                fw_valid: false,
                rspciphy: true,
                fw_ulp: false,
                fw_ulp_exit_us: Some(30_000),
                fw_exit_at: None,
                fw_holds_until: 0,
                swflag: false,
                phy_present: true,
                phy_powered: true,
                phy_ulp: false,
                phy_in_reset: false,
                phy_up_at: 0,
                phy_power_up_us: 20_000,
                phy_reset_up_us: 10_000,
                has_lpcd: true,
                lpcd: false,
                lanphypc_low_at: None,
                phy,
                page: [0, 0],
                link_at: None,
                mdic_stuck: false,
                mac_reset_stuck: false,
                mac_reset_done_at: None,
                init_done_at: None,
                k1: true,
                mac_resets: 0,
                phy_resets: 0,
                power_cycles: 0,
                autoneg_restarts: 0,
                ulp_commits: Vec::new(),
                violations: Vec::new(),
            }),
        }
    }

    /// The PHY left in ULP by the operating system that shut down: it
    /// does not answer MDIO, its ULP configuration has the mode and
    /// indication set; with `firmware`, the ME firmware put it there
    /// (ULP_CFG_DONE).
    pub fn in_ulp(firmware: bool) -> Model {
        let m = Model::new();
        {
            let mut s = m.s.borrow_mut();
            s.phy_ulp = true;
            s.fw_valid = firmware;
            s.fw_ulp = firmware;
            s.phy.insert((ULP_CONFIG1.page, ULP_CONFIG1.reg), ULP_IND | ULP_STICKY | ULP_EN_LANPHYPC | ULP_RESET_TO_SMBUS);
            s.phy.insert((CV_SMB_CTRL.page, CV_SMB_CTRL.reg), CV_SMB_CTRL_FORCE_SMBUS);
            s.regs.insert(CTRL_EXT, CTRL_EXT_FORCE_SMBUS);
        }
        m
    }

    pub fn phy_reg(&self, r: PhyReg) -> u16 {
        *self.s.borrow().phy.get(&(r.page, r.reg)).unwrap_or(&0)
    }

    pub fn reg(&self, offset: u32) -> u32 {
        self.read32(offset)
    }
}

impl State {
    fn tick(&mut self) {
        self.now += 1;
        let now = self.now;
        if let Some(t) = self.fw_exit_at {
            if now >= t {
                self.fw_exit_at = None;
                self.fw_ulp = false;
                self.phy_ulp = false;
                let k = (ULP_CONFIG1.page, ULP_CONFIG1.reg);
                let v = *self.phy.get(&k).unwrap_or(&0);
                self.phy.insert(k, v & !(ULP_STICKY | ULP_EN_LANPHYPC | ULP_RESET_TO_SMBUS));
            }
        }
        if let Some(t) = self.mac_reset_done_at {
            if now >= t {
                self.mac_reset_done_at = None;
                let c = self.regs.get(&CTRL).copied().unwrap_or(0);
                self.regs.insert(CTRL, c & !CTRL_RST);
                let e = self.regs.get(&CTRL_EXT).copied().unwrap_or(0);
                self.regs.insert(CTRL_EXT, e & !CTRL_EXT_FORCE_SMBUS);
                self.init_done_at = Some(now + 1_000);
            }
        }
        if let Some(t) = self.init_done_at {
            if now >= t {
                self.init_done_at = None;
                let s = self.regs.get(&STATUS).copied().unwrap_or(0);
                self.regs.insert(STATUS, s | STATUS_LAN_INIT_DONE);
                let m = NVM_MAC;
                self.regs.insert(RAL0, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
                self.regs.insert(RAH0, u32::from(m[4]) | (u32::from(m[5]) << 8) | RAH_AV);
            }
        }
        if self.phy_powered && self.has_lpcd && self.lanphypc_low_at.is_none() && self.power_cycles > 0 && now >= self.phy_up_at {
            self.lpcd = true;
        }
    }

    fn phy_answers(&self) -> bool {
        self.phy_present && self.phy_powered && !self.phy_ulp && !self.phy_in_reset && self.now >= self.phy_up_at
    }

    fn link(&self) -> bool {
        self.link_at.is_some_and(|t| self.now >= t) && self.phy_answers()
    }

    fn mdic(&mut self, cmd: u32) -> u32 {
        if !self.swflag {
            self.violations.push(std::format!("MDIC {cmd:08x} without the semaphore"));
        }
        if self.mdic_stuck {
            return cmd & !MDIC_READY;
        }
        let phy = ((cmd >> MDIC_PHY_SHIFT) & 0x1F) as u8;
        let reg = ((cmd >> MDIC_REG_SHIFT) & 0x1F) as u8;
        let op = cmd & (0b11 << 26);
        let slot = match phy {
            PCH_PHY_ADDR => 0,
            PCH_PHY_ADDR_HIGH => 1,
            _ => return cmd | MDIC_READY | MDIC_ERROR,
        };
        if !self.phy_answers() {
            return cmd | MDIC_READY | MDIC_ERROR;
        }
        let value = cmd as u16;
        if reg == PHY_PAGE_SELECT {
            if op == MDIC_OP_WRITE {
                self.page[slot] = value >> PHY_PAGE_SHIFT;
            }
            return (cmd & !0xFFFF) | u32::from(self.page[slot] << PHY_PAGE_SHIFT) | MDIC_READY;
        }
        let page = self.page[slot];
        let right_address = if page >= PCH_HIGH_PAGES { slot == 1 } else { slot == 0 };
        if !right_address {
            self.violations.push(std::format!("page {page} reached at PHY address {phy}"));
            return cmd | MDIC_READY | MDIC_ERROR;
        }
        let key = (page, reg);
        if op == MDIC_OP_WRITE {
            let mut v = value;
            if key == (0, PHY_BMCR) {
                if v & BMCR_ANRESTART != 0 {
                    self.autoneg_restarts += 1;
                    self.link_at = Some(self.now + 100_000);
                }
                v &= !(BMCR_RESET | BMCR_ANRESTART);
            }
            if key == (ULP_CONFIG1.page, ULP_CONFIG1.reg) && v & ULP_START != 0 {
                self.ulp_commits.push(v & !ULP_START);
                v &= !ULP_START;
            }
            self.phy.insert(key, v);
            cmd | MDIC_READY
        } else {
            let mut v = *self.phy.get(&key).unwrap_or(&0);
            if key == (0, PHY_BMSR) && self.link() {
                v |= BMSR_LINK | BMSR_ANCOMPLETE;
            }
            (cmd & !0xFFFF) | u32::from(v) | MDIC_READY
        }
    }
}

impl Hw for Model {
    fn read32(&self, offset: u32) -> u32 {
        let mut s = self.s.borrow_mut();
        s.tick();
        let stored = s.regs.get(&offset).copied().unwrap_or(0);
        match offset {
            EXTCNF_CTRL => (stored & !EXTCNF_CTRL_SWFLAG) | if s.swflag { EXTCNF_CTRL_SWFLAG } else { 0 },
            FWSM => {
                (if s.fw_valid { FWSM_FW_VALID } else { 0 })
                    | (if s.rspciphy { FWSM_RSPCIPHY } else { 0 })
                    | (if s.fw_ulp { FWSM_ULP_CFG_DONE } else { 0 })
            }
            STATUS => (stored & !STATUS_LU) | if s.link() { STATUS_LU } else { 0 },
            CTRL_EXT => stored | if s.lpcd { CTRL_EXT_LPCD } else { 0 },
            KMRNCTRLSTA => {
                if (stored >> KMRN_OFFSET_SHIFT) & 0x1F == KMRN_K1_CONFIG && s.k1 {
                    u32::from(KMRN_K1_ENABLE)
                } else {
                    0
                }
            }
            _ => stored,
        }
    }

    fn write32(&self, offset: u32, value: u32) {
        let mut s = self.s.borrow_mut();
        s.tick();
        let now = s.now;
        let old = s.regs.get(&offset).copied().unwrap_or(0);
        match offset {
            MDIC => {
                let v = s.mdic(value);
                s.regs.insert(MDIC, v);
            }
            EXTCNF_CTRL => {
                s.swflag = value & EXTCNF_CTRL_SWFLAG != 0 && (s.swflag || now >= s.fw_holds_until);
                s.regs.insert(offset, value & !EXTCNF_CTRL_SWFLAG);
            }
            H2ME => {
                if value & H2ME_ENFORCE_SETTINGS != 0 && value & H2ME_ULP == 0 && s.fw_valid && s.fw_ulp {
                    if let Some(us) = s.fw_ulp_exit_us {
                        s.fw_exit_at.get_or_insert(now + us);
                    }
                }
                s.regs.insert(offset, value);
            }
            CTRL_EXT => {
                if value & CTRL_EXT_LPCD != 0 {
                    s.lpcd = false;
                }
                s.regs.insert(offset, value & !CTRL_EXT_LPCD);
            }
            CTRL => {
                let override_on = value & CTRL_LANPHYPC_OVERRIDE != 0;
                let low = override_on && value & CTRL_LANPHYPC_VALUE == 0;
                if low && s.lanphypc_low_at.is_none() {
                    if s.regs.get(&CTRL_EXT).copied().unwrap_or(0) & CTRL_EXT_FORCE_SMBUS == 0 {
                        s.violations.push("LANPHYPC cycled without SMBus forced".into());
                    }
                    s.lanphypc_low_at = Some(now);
                    s.phy_powered = false;
                }
                if !low {
                    if let Some(t) = s.lanphypc_low_at.take() {
                        if now - t < 10 {
                            s.violations.push(std::format!("LANPHYPC low for {} us", now - t));
                        }
                        let was_ulp = s.phy_ulp;
                        s.phy_powered = true;
                        s.phy_ulp = false;
                        s.power_cycles += 1;
                        s.phy_up_at = now + s.phy_power_up_us;
                        s.page = [0, 0];
                        s.phy.insert((CV_SMB_CTRL.page, CV_SMB_CTRL.reg), CV_SMB_CTRL_FORCE_SMBUS);
                        if was_ulp {
                            let k = (ULP_CONFIG1.page, ULP_CONFIG1.reg);
                            let v = *s.phy.get(&k).unwrap_or(&0);
                            s.phy.insert(k, v | ULP_IND);
                        }
                    }
                }
                if value & CTRL_RST != 0 && old & CTRL_RST == 0 {
                    if !s.swflag {
                        s.violations.push("CTRL.RST without the semaphore".into());
                    }
                    s.mac_resets += 1;
                    let st = s.regs.get(&STATUS).copied().unwrap_or(0);
                    s.regs.insert(STATUS, st & !STATUS_LAN_INIT_DONE);
                    if !s.mac_reset_stuck {
                        s.mac_reset_done_at = Some(now + 50);
                    }
                }
                let phy_rst = value & CTRL_PHY_RST != 0;
                if phy_rst && old & CTRL_PHY_RST == 0 {
                    if !s.swflag {
                        s.violations.push("CTRL.PHY_RST without the semaphore".into());
                    }
                    if s.rspciphy {
                        s.phy_in_reset = true;
                    } else {
                        s.violations.push("CTRL.PHY_RST while the firmware blocks it".into());
                    }
                }
                if !phy_rst && s.phy_in_reset {
                    s.phy_in_reset = false;
                    s.phy_resets += 1;
                    s.page = [0, 0];
                    s.phy_up_at = now + s.phy_reset_up_us;
                }
                // RST reads back set until the reset is done.
                let keep_rst = old & CTRL_RST != 0 && s.mac_reset_done_at.is_some() || s.mac_reset_stuck && old & CTRL_RST != 0;
                let v = if keep_rst { value | CTRL_RST } else { value };
                s.regs.insert(offset, v);
            }
            _ => {
                s.regs.insert(offset, value);
            }
        }
    }

    fn now_us(&self) -> u64 {
        self.s.borrow().now
    }

    fn delay_us(&self, us: u64) {
        let mut s = self.s.borrow_mut();
        // Time passes in steps, so the firmware's and the PHY's events
        // happen when they are due.
        for _ in 0..us.min(16) {
            s.tick();
        }
        if us > 16 {
            s.now += us - 16;
            s.tick();
        }
    }
}
