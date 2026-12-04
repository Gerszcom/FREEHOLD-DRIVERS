//! Host tests of the PCH LAN sequences against the register model
//! (`model.rs`): MDIO through MDIC, the semaphore, leaving ULP (by the
//! firmware and by the host), the interconnect, the resets — and every
//! timeout and failure path, each bounded in (simulated) time.

extern crate std;

use crate::mdio;
use crate::model::{Model, NVM_MAC, PHY_ID};
use crate::pch::{self, PhyReset, Semaphore};
use crate::regs::*;
use crate::{Error, Hw};

fn no_violations(m: &Model) {
    let s = m.s.borrow();
    assert!(s.violations.is_empty(), "violations: {:?}", s.violations);
}

fn released(m: &Model) {
    assert!(!m.s.borrow().swflag, "the semaphore is left held");
}

#[test]
fn mdic_read_write_and_pages() {
    let m = Model::new();
    let _sem = Semaphore::acquire(&m).unwrap();
    // Page 0 at address 2.
    assert_eq!(pch::pch_phy_id(&m).unwrap(), (u32::from(PHY_ID.0) << 16) | u32::from(PHY_ID.1));
    // A page at or above 768 goes to address 1, below to address 2.
    assert_eq!(mdio::pch_address(779), PCH_PHY_ADDR_HIGH);
    assert_eq!(mdio::pch_address(0), PCH_PHY_ADDR);
    mdio::pch_write(&m, ULP_CONFIG1, 0x1234 & !ULP_START).unwrap();
    assert_eq!(mdio::pch_read(&m, ULP_CONFIG1).unwrap(), 0x1234 & !ULP_START);
    assert_eq!(m.phy_reg(ULP_CONFIG1), 0x1234 & !ULP_START);
    // The command's fields: op, PHY, register, data.
    mdio::write(&m, PCH_PHY_ADDR, PHY_PAGE_SELECT, 0).unwrap();
    mdio::write(&m, PCH_PHY_ADDR, 9, 0xBEEF).unwrap();
    assert_eq!(mdio::read(&m, PCH_PHY_ADDR, 9).unwrap(), 0xBEEF);
    drop(_sem);
    no_violations(&m);
    released(&m);
}

#[test]
fn mdic_no_phy_is_an_error() {
    let m = Model::new();
    let _sem = Semaphore::acquire(&m).unwrap();
    assert_eq!(mdio::read(&m, 7, PHY_ID1), Err(Error::MdioError));
}

#[test]
fn mdic_never_ready_times_out_in_bounded_time() {
    let m = Model::new();
    m.s.borrow_mut().mdic_stuck = true;
    let _sem = Semaphore::acquire(&m).unwrap();
    let t0 = m.now_us();
    assert_eq!(mdio::read(&m, PCH_PHY_ADDR, PHY_ID1), Err(Error::MdioTimeout));
    let took = m.now_us() - t0;
    assert!((mdio::MDIC_TIMEOUT_US..mdio::MDIC_TIMEOUT_US + 1_000).contains(&took), "took {took} us");
}

#[test]
fn semaphore_waits_for_the_firmware() {
    let m = Model::new();
    m.s.borrow_mut().fw_holds_until = 300_000;
    let sem = Semaphore::acquire(&m).unwrap();
    assert!(m.now_us() >= 300_000, "granted before the firmware let go");
    assert!(m.s.borrow().swflag);
    drop(sem);
    released(&m);
}

#[test]
fn semaphore_denied_by_the_firmware_times_out() {
    let m = Model::new();
    m.s.borrow_mut().fw_holds_until = u64::MAX;
    let t0 = m.now_us();
    assert_eq!(Semaphore::acquire(&m).err(), Some(Error::SemaphoreDenied));
    let took = m.now_us() - t0;
    assert!((pch::SEM_GRANT_US..pch::SEM_GRANT_US + 10_000).contains(&took), "took {took} us");
    released(&m);
}

#[test]
fn semaphore_held_by_another_agent_is_busy() {
    let m = Model::new();
    m.s.borrow_mut().swflag = true;
    assert_eq!(Semaphore::acquire(&m).err(), Some(Error::SemaphoreBusy));
    assert!(m.now_us() >= pch::SEM_STALE_US);
}

#[test]
fn bring_up_cold_board() {
    let m = Model::new();
    let r = pch::bring_up(&m).unwrap();
    no_violations(&m);
    released(&m);
    assert!(!r.firmware && !r.power_cycled && !r.ulp_by_firmware && !r.stale_semaphore);
    assert_eq!(r.ulp_config, 0);
    assert_eq!(r.phy_reset, Some(PhyReset::Done));
    assert!(r.init_done && r.k1);
    let s = m.s.borrow();
    assert_eq!((s.mac_resets, s.phy_resets, s.power_cycles, s.autoneg_restarts), (1, 1, 0, 1));
    drop(s);
    // The MAC address the NVM load left in RAR0; link up set.
    assert_eq!(pch::rar0_mac(&m), Some(NVM_MAC));
    assert!(m.reg(CTRL) & CTRL_SLU != 0);
    assert_eq!(m.reg(CTRL) & (CTRL_RST | CTRL_PHY_RST | CTRL_LANPHYPC_OVERRIDE), 0);
    // The link comes up after autonegotiation.
    m.delay_us(150_000);
    assert!(m.reg(STATUS) & STATUS_LU != 0);
    std::println!("{r}");
}

#[test]
fn ulp_left_by_the_firmware() {
    let m = Model::in_ulp(true);
    let r = pch::bring_up(&m).unwrap();
    no_violations(&m);
    released(&m);
    assert!(r.firmware && r.ulp_by_firmware && !r.power_cycled);
    // The request is withdrawn once done; the PHY's ULP options are gone
    // and SMBus is unforced on both sides.
    assert_eq!(m.reg(H2ME) & (H2ME_ENFORCE_SETTINGS | H2ME_ULP), 0);
    assert_eq!(m.phy_reg(ULP_CONFIG1) & ULP_EXIT_CLEAR, 0);
    assert_ne!(r.ulp_config & ULP_IND, 0);
    assert!(r.smbus_unforced);
    assert_eq!(m.phy_reg(CV_SMB_CTRL) & CV_SMB_CTRL_FORCE_SMBUS, 0);
    assert_eq!(m.reg(CTRL_EXT) & CTRL_EXT_FORCE_SMBUS, 0);
    std::println!("{r}");
}

#[test]
fn ulp_firmware_never_answers() {
    let m = Model::in_ulp(true);
    m.s.borrow_mut().fw_ulp_exit_us = None;
    let t0 = m.now_us();
    assert_eq!(pch::bring_up(&m).err(), Some(Error::UlpExitTimeout));
    let took = m.now_us() - t0;
    assert!((pch::ULP_EXIT_US..pch::ULP_EXIT_US + 20_000).contains(&took), "took {took} us");
    // The request is withdrawn even so; nothing else was touched.
    assert_eq!(m.reg(H2ME) & H2ME_ENFORCE_SETTINGS, 0);
    assert_eq!(m.s.borrow().mac_resets, 0);
    released(&m);
}

#[test]
fn ulp_left_by_the_host_through_lanphypc() {
    let m = Model::in_ulp(false);
    let r = pch::bring_up(&m).unwrap();
    no_violations(&m);
    released(&m);
    assert!(!r.firmware && r.power_cycled && r.lpcd_seen);
    assert_eq!(m.s.borrow().power_cycles, 1);
    // The ULP indication and options were cleared and committed (START).
    assert_ne!(r.ulp_config & (ULP_IND | ULP_STICKY), 0);
    assert_eq!(m.phy_reg(ULP_CONFIG1) & (ULP_EXIT_CLEAR | ULP_START), 0);
    let commits = m.s.borrow().ulp_commits.clone();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0] & ULP_EXIT_CLEAR, 0);
    // The PHY came up on SMBus; the interconnect is PCIe-based again.
    assert!(r.smbus_unforced);
    assert_eq!(m.phy_reg(CV_SMB_CTRL) & CV_SMB_CTRL_FORCE_SMBUS, 0);
    assert_eq!(m.reg(CTRL_EXT) & CTRL_EXT_FORCE_SMBUS, 0);
    assert_eq!(m.reg(CTRL) & CTRL_LANPHYPC_OVERRIDE, 0);
    assert_eq!(pch::rar0_mac(&m), Some(NVM_MAC));
    std::println!("{r}");
}

#[test]
fn lanphypc_without_lpcd_waits_the_whole_time() {
    let m = Model::in_ulp(false);
    m.s.borrow_mut().has_lpcd = false;
    let r = pch::bring_up(&m).unwrap();
    no_violations(&m);
    assert!(r.power_cycled && !r.lpcd_seen);
}

#[test]
fn ulp_with_firmware_that_left_the_phy_unreachable() {
    // The firmware says it is done, but the PHY still does not answer:
    // the host cycles its power as well.
    let m = Model::in_ulp(true);
    m.s.borrow_mut().fw_ulp = false;
    let r = pch::bring_up(&m).unwrap();
    no_violations(&m);
    assert!(r.firmware && !r.ulp_by_firmware && r.power_cycled);
}

#[test]
fn dead_phy_is_reported() {
    let m = Model::new();
    m.s.borrow_mut().phy_present = false;
    let t0 = m.now_us();
    assert_eq!(pch::bring_up(&m).err(), Some(Error::PhyInaccessible));
    assert!(m.now_us() - t0 < 1_000_000, "gave up in bounded time");
    assert_eq!(m.s.borrow().power_cycles, 1);
    no_violations(&m);
    released(&m);
}

#[test]
fn phy_reset_blocked_by_the_firmware() {
    let m = Model::new();
    {
        let mut s = m.s.borrow_mut();
        s.fw_valid = true;
        s.rspciphy = false;
    }
    let r = pch::bring_up(&m).unwrap();
    no_violations(&m);
    assert_eq!(r.phy_reset, Some(PhyReset::Blocked));
    assert_eq!(m.s.borrow().phy_resets, 0);
}

#[test]
fn mac_reset_that_never_ends() {
    let m = Model::new();
    m.s.borrow_mut().mac_reset_stuck = true;
    assert_eq!(pch::bring_up(&m).err(), Some(Error::MacResetTimeout));
    released(&m);
}

#[test]
fn phy_that_does_not_come_back_from_reset() {
    let m = Model::new();
    m.s.borrow_mut().phy_reset_up_us = u64::MAX / 2;
    assert_eq!(pch::bring_up(&m).err(), Some(Error::PhyInaccessible));
    released(&m);
}

#[test]
fn stale_semaphore_from_an_earlier_run() {
    let m = Model::new();
    m.s.borrow_mut().swflag = true;
    let r = pch::bring_up(&m).unwrap();
    assert!(r.stale_semaphore);
    no_violations(&m);
    released(&m);
}

#[test]
fn semaphore_denied_during_bring_up() {
    let m = Model::new();
    m.s.borrow_mut().fw_holds_until = u64::MAX;
    assert_eq!(pch::bring_up(&m).err(), Some(Error::SemaphoreDenied));
    assert_eq!(m.s.borrow().mac_resets, 0, "no reset without the semaphore");
    no_violations(&m);
}

#[test]
fn k1_reported_as_configured() {
    let m = Model::new();
    m.s.borrow_mut().k1 = false;
    assert!(!pch::bring_up(&m).unwrap().k1);
}

#[test]
fn rar0_without_an_address() {
    let m = Model::new();
    assert_eq!(pch::rar0_mac(&m), None);
    m.write32(RAL0, 0xFFFF_FFFF);
    m.write32(RAH0, 0xFFFF | RAH_AV);
    assert_eq!(pch::rar0_mac(&m), None);
    m.write32(RAL0, 0x0403_0201);
    m.write32(RAH0, 0x0605);
    assert_eq!(pch::rar0_mac(&m), None, "address valid bit clear");
}

#[test]
fn every_id_is_unique_and_named() {
    let mut ids: std::vec::Vec<u16> = PCH_LAN_IDS.iter().map(|(id, _)| *id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), PCH_LAN_IDS.len());
    // The M70q Gen 3's (Alder Lake-S, Q670).
    assert!(pch_lan_name(0x1A1C).unwrap().contains("I219-LM"));
    assert!(pch_lan_name(0x1A1D).unwrap().contains("I219-V"));
    assert_eq!(pch_lan_name(0x10D3), None);
}
