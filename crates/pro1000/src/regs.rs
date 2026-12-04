//! Registers (byte offsets into BAR0) and their bits, with the manual each
//! comes from (see the crate's documentation for the documents), and the
//! PCH LAN's PCI device IDs.

// ---- The MAC registers every member has ([8254x SDM], [82574], [ICH SDM]).

/// Device Control.
pub const CTRL: u32 = 0x0000;
/// Device Status.
pub const STATUS: u32 = 0x0008;
/// EEPROM Read (8254x, 82574L; the PCH LAN loads its NVM itself).
pub const EERD: u32 = 0x0014;
/// Extended Device Control.
pub const CTRL_EXT: u32 = 0x0018;
/// MDI Control: the MAC's MDIO master.
pub const MDIC: u32 = 0x0020;
/// Kumeran Control and Status: the PCIe-based MAC/PHY interconnect's own
/// registers ([ICH SDM]).
pub const KMRNCTRLSTA: u32 = 0x0034;
pub const ICR: u32 = 0x00C0;
pub const IMS: u32 = 0x00D0;
pub const IMC: u32 = 0x00D8;
/// The 82574L's interrupt vector allocation: which MSI-X entry each cause
/// is sent to ([82574]).
pub const IVAR: u32 = 0x00E4;
pub const RCTL: u32 = 0x0100;
pub const TCTL: u32 = 0x0400;
pub const TIPG: u32 = 0x0410;
/// Extended Configuration Control ([ICH SDM]): holds the MDIO software
/// ownership flag on the chipset-integrated MACs.
pub const EXTCNF_CTRL: u32 = 0x0F00;
pub const RDBAL: u32 = 0x2800;
pub const RDBAH: u32 = 0x2804;
pub const RDLEN: u32 = 0x2808;
pub const RDH: u32 = 0x2810;
pub const RDT: u32 = 0x2818;
pub const TDBAL: u32 = 0x3800;
pub const TDBAH: u32 = 0x3804;
pub const TDLEN: u32 = 0x3808;
pub const TDH: u32 = 0x3810;
pub const TDT: u32 = 0x3818;
pub const MTA: u32 = 0x5200;
pub const RAL0: u32 = 0x5400;
pub const RAH0: u32 = 0x5404;
/// On the PCH LAN, the host-to-ME register (the 8257x's SWSM offset): the
/// driver's requests to the Management Engine's firmware.
pub const H2ME: u32 = 0x5B50;
/// Firmware Semaphore / status ([ICH SDM]): what the ME's firmware says.
pub const FWSM: u32 = 0x5B54;

// ---- CTRL.
/// Full duplex.
pub const CTRL_FD: u32 = 1 << 0;
pub const CTRL_ASDE: u32 = 1 << 5;
/// Set link up.
pub const CTRL_SLU: u32 = 1 << 6;
/// The PCH LAN's LANPHYPC override: CTRL drives the PHY's power control
/// pin (with CTRL_LANPHYPC_VALUE) instead of the MAC's own logic ([I219]
/// "LANPHYPC"; [PCH]).
pub const CTRL_LANPHYPC_OVERRIDE: u32 = 1 << 16;
/// LANPHYPC's level while overridden: 0 powers the PHY down.
pub const CTRL_LANPHYPC_VALUE: u32 = 1 << 17;
/// MAC software reset (self-clearing).
pub const CTRL_RST: u32 = 1 << 26;
/// PHY reset (held while set).
pub const CTRL_PHY_RST: u32 = 1 << 31;

// ---- STATUS.
pub const STATUS_LU: u32 = 1 << 1;
/// The PCH LAN finished its initialisation after a reset (NVM loaded:
/// RAR0 holds the MAC address).
pub const STATUS_LAN_INIT_DONE: u32 = 1 << 9;

// ---- CTRL_EXT.
/// The LANPHYPC power cycle is done (PCH LAN; write 1 to clear).
pub const CTRL_EXT_LPCD: u32 = 1 << 2;
/// Force the MAC/PHY interconnect to SMBus (PCH LAN).
pub const CTRL_EXT_FORCE_SMBUS: u32 = 1 << 11;
/// The MSI-X pending-bit array is in use (82574L with MSI-X).
pub const CTRL_EXT_PBA_SUPPORT: u32 = 1 << 31;

// ---- MDIC ([8254x SDM]): data 15:0, register 20:16, PHY 25:21, op 27:26.
pub const MDIC_REG_SHIFT: u32 = 16;
pub const MDIC_PHY_SHIFT: u32 = 21;
pub const MDIC_OP_WRITE: u32 = 0b01 << 26;
pub const MDIC_OP_READ: u32 = 0b10 << 26;
pub const MDIC_READY: u32 = 1 << 28;
pub const MDIC_ERROR: u32 = 1 << 30;

// ---- KMRNCTRLSTA: data 15:0, offset 20:16, read enable 21.
pub const KMRN_OFFSET_SHIFT: u32 = 16;
pub const KMRN_REN: u32 = 1 << 21;
/// Kumeran register 7: K1 configuration; bit 1 enables K1 ([ICH SDM]).
pub const KMRN_K1_CONFIG: u32 = 0x07;
pub const KMRN_K1_ENABLE: u16 = 1 << 1;

// ---- EXTCNF_CTRL.
/// MDIO software ownership: set by software to take the MDIO/PHY
/// configuration path, read back set only if granted; the firmware keeps
/// it clear while it owns MDIO ([ICH SDM]).
pub const EXTCNF_CTRL_SWFLAG: u32 = 1 << 5;

// ---- FWSM.
/// The firmware allows the host to reset the PHY (PHY reset not blocked).
pub const FWSM_RSPCIPHY: u32 = 1 << 6;
/// The firmware has the PHY configured for ULP (cleared once it left it).
pub const FWSM_ULP_CFG_DONE: u32 = 1 << 10;
/// The ME's firmware is present and valid.
pub const FWSM_FW_VALID: u32 = 1 << 15;

// ---- H2ME.
/// The host asks for ULP (set) or for leaving it (clear).
pub const H2ME_ULP: u32 = 1 << 11;
/// The firmware is to apply H2ME's ULP request now.
pub const H2ME_ENFORCE_SETTINGS: u32 = 1 << 12;

// ---- Interrupt causes (ICR, IMS). Without MSI-X: transmit descriptor
// written back, link status change, receive minimum threshold, receiver
// overrun, receive timer (a frame written back).
pub const ICR_TXDW: u32 = 1 << 0;
pub const ICR_LSC: u32 = 1 << 2;
pub const ICR_RXDMT0: u32 = 1 << 4;
pub const ICR_RXO: u32 = 1 << 6;
pub const ICR_RXT0: u32 = 1 << 7;
// With MSI-X (82574L): receive queue 0, transmit queue 0, and "other".
pub const ICR_RXQ0: u32 = 1 << 20;
pub const ICR_TXQ0: u32 = 1 << 22;
pub const ICR_OTHER: u32 = 1 << 24;
/// IVAR: receive queue 0 (bits 3:0), transmit queue 0 (11:8) and other
/// (19:16) each to MSI-X entry 0, valid (bit 3 of each field).
pub const IVAR_ALL_TO_ENTRY_0: u32 = 0x8 | (0x8 << 8) | (0x8 << 16);

pub const RAH_AV: u32 = 1 << 31;

pub const RCTL_EN: u32 = 1 << 1;
pub const RCTL_MPE: u32 = 1 << 4;
pub const RCTL_BAM: u32 = 1 << 15;
pub const RCTL_SECRC: u32 = 1 << 26;

pub const TCTL_EN: u32 = 1 << 1;
pub const TCTL_PSP: u32 = 1 << 3;
pub const TCTL_CT: u32 = 0x10 << 4;
pub const TCTL_COLD: u32 = 0x40 << 12;

// ---- PHY registers (IEEE 802.3 clause 22, and [I217]/[I218]/[I219]).

/// Basic mode control.
pub const PHY_BMCR: u8 = 0;
/// Basic mode status.
pub const PHY_BMSR: u8 = 1;
pub const PHY_ID1: u8 = 2;
pub const PHY_ID2: u8 = 3;
pub const BMCR_RESET: u16 = 1 << 15;
pub const BMCR_ANENABLE: u16 = 1 << 12;
pub const BMCR_ANRESTART: u16 = 1 << 9;
pub const BMSR_LINK: u16 = 1 << 2;
pub const BMSR_ANCOMPLETE: u16 = 1 << 5;

/// The PCH LAN PHY's MDIO address for pages below 768 ([I217]–[I219]).
pub const PCH_PHY_ADDR: u8 = 2;
/// ... and for pages 768 and above (the port control and power
/// management pages).
pub const PCH_PHY_ADDR_HIGH: u8 = 1;
pub const PCH_HIGH_PAGES: u16 = 768;
/// The page select register: the page number shifted left by 5.
pub const PHY_PAGE_SELECT: u8 = 31;
pub const PHY_PAGE_SHIFT: u32 = 5;

/// A PHY register on a page: (page, register 0–31).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhyReg {
    pub page: u16,
    pub reg: u8,
}

/// SMBus control (page 769, register 23): bit 0 forces the PHY's side of
/// the interconnect to SMBus.
pub const CV_SMB_CTRL: PhyReg = PhyReg { page: 769, reg: 23 };
pub const CV_SMB_CTRL_FORCE_SMBUS: u16 = 1 << 0;
/// ULP configuration 1 (page 779, register 16).
pub const ULP_CONFIG1: PhyReg = PhyReg { page: 779, reg: 16 };
/// Start: commit the configuration (self-clearing).
pub const ULP_START: u16 = 1 << 0;
/// ULP indication: the PHY was in ULP (sticky until cleared).
pub const ULP_IND: u16 = 1 << 2;
pub const ULP_STICKY: u16 = 1 << 4;
pub const ULP_INBAND_EXIT: u16 = 1 << 5;
pub const ULP_WOL_HOST: u16 = 1 << 6;
pub const ULP_RESET_TO_SMBUS: u16 = 1 << 8;
pub const ULP_EN_LANPHYPC: u16 = 1 << 10;
pub const ULP_DIS_CLR_STICKY_ON_PERST: u16 = 1 << 11;
pub const ULP_DIS_SMB_PERST: u16 = 1 << 12;
/// What the host clears to leave ULP and keep the PHY out of it: every
/// ULP entry and ULP-mode option, and the indication.
pub const ULP_EXIT_CLEAR: u16 = ULP_IND
    | ULP_STICKY
    | ULP_INBAND_EXIT
    | ULP_WOL_HOST
    | ULP_RESET_TO_SMBUS
    | ULP_EN_LANPHYPC
    | ULP_DIS_CLR_STICKY_ON_PERST
    | ULP_DIS_SMB_PERST;

// ---- The PCH LAN's PCI device IDs (vendor 8086).

/// Every I217, I218 and I219 ("Ethernet Connection") device ID, with its
/// name. From the PCI ID Repository (pci-ids.ucw.cz, `pci.ids` version
/// 2026.12.04, vendor 8086), except 550C/550D (I219-LM/V (19), Alder Lake),
/// which it does not list: they are named in FreeBSD's commit 77b70ad751df
/// message ("e1000: Move I219 LM19/V19 to ADL", October 2024; IDs only).
/// The ThinkCentre M70q Gen 3 (Q670, Alder Lake-S) carries 1A1C (I219-LM
/// (17)) or 1A1D (I219-V (17)); Ubuntu's certification lists 8086:1A1C
/// in the ThinkStation P360 Tiny, the same platform.
pub const PCH_LAN_IDS: &[(u16, &str)] = &[
    (0x153A, "Ethernet Connection I217-LM"),
    (0x153B, "Ethernet Connection I217-V"),
    (0x155A, "Ethernet Connection I218-LM"),
    (0x1559, "Ethernet Connection I218-V"),
    (0x15A0, "Ethernet Connection (2) I218-LM"),
    (0x15A1, "Ethernet Connection (2) I218-V"),
    (0x15A2, "Ethernet Connection (3) I218-LM"),
    (0x15A3, "Ethernet Connection (3) I218-V"),
    (0x156F, "Ethernet Connection I219-LM"),
    (0x1570, "Ethernet Connection I219-V"),
    (0x15B7, "Ethernet Connection (2) I219-LM"),
    (0x15B8, "Ethernet Connection (2) I219-V"),
    (0x15B9, "Ethernet Connection (3) I219-LM"),
    (0x15D7, "Ethernet Connection (4) I219-LM"),
    (0x15D8, "Ethernet Connection (4) I219-V"),
    (0x15E3, "Ethernet Connection (5) I219-LM"),
    (0x15D6, "Ethernet Connection (5) I219-V"),
    (0x15BD, "Ethernet Connection (6) I219-LM"),
    (0x15BE, "Ethernet Connection (6) I219-V"),
    (0x15BB, "Ethernet Connection (7) I219-LM"),
    (0x15BC, "Ethernet Connection (7) I219-V"),
    (0x15DF, "Ethernet Connection (8) I219-LM"),
    (0x15E0, "Ethernet Connection (8) I219-V"),
    (0x15E1, "Ethernet Connection (9) I219-LM"),
    (0x15E2, "Ethernet Connection (9) I219-V"),
    (0x0D4E, "400 Series Chipset Family On-Package GbE Controller (Corporate/vPro)"),
    (0x0D4F, "400 Series Chipset Family On-Package GbE Controller (Consumer)"),
    (0x0D4C, "400 Series Chipset Family GbE Controller (Corporate/vPro)"),
    (0x0D4D, "400 Series Chipset Family GbE Controller (Consumer)"),
    (0x0D53, "Ethernet Connection (12) I219-LM"),
    (0x0D55, "Ethernet Connection (12) I219-V"),
    (0x15FB, "Ethernet Connection (13) I219-LM"),
    (0x15FC, "Ethernet Connection (13) I219-V"),
    (0x15F9, "500 Series Chipset Family GbE Controller (Corporate/vPro)"),
    (0x15FA, "500 Series Chipset Family GbE Controller (Consumer)"),
    (0x15F4, "Ethernet Connection (15) I219-LM"),
    (0x15F5, "Ethernet Connection (15) I219-V"),
    (0x1A1E, "Ethernet Connection (16) I219-LM"),
    (0x1A1F, "Ethernet Connection (16) I219-V"),
    (0x1A1C, "Ethernet Connection (17) I219-LM"),
    (0x1A1D, "Ethernet Connection (17) I219-V"),
    (0x550A, "Ethernet Connection (18) I219-LM"),
    (0x550B, "Ethernet Connection (18) I219-LM"),
    (0x550C, "Ethernet Connection (19) I219-LM"),
    (0x550D, "Ethernet Connection (19) I219-V"),
    (0x550E, "Ethernet Connection (20) I219-LM"),
    (0x550F, "Ethernet Connection (20) I219-V"),
    (0x5510, "Ethernet Connection (21) I219-LM"),
    (0x5511, "Ethernet Connection (21) I219-V"),
    (0x0DC7, "Ethernet Connection I219-LM"),
    (0x0DC8, "Ethernet Connection I219-V"),
    (0x0DC5, "Ethernet Connection (23) I219-LM"),
    (0x0DC6, "Ethernet Connection (23) I219-V"),
    (0x57A0, "Ethernet Connection (24) I219-LM"),
    (0x57A1, "Ethernet Connection (24) I219-V"),
    (0x57B3, "Ethernet Connection (25) I219-LM"),
    (0x57B4, "Ethernet Connection (25) I219-V"),
    (0x57B5, "Ethernet Connection (26) I219-LM"),
    (0x57B6, "Ethernet Connection (26) I219-V"),
    (0x57B7, "Ethernet Connection (27) I219-LM"),
    (0x57B8, "Ethernet Connection (27) I219-V"),
    (0x57B9, "Ethernet Connection (29) I219-LM"),
    (0x57BA, "Ethernet Connection (29) I219-V"),
];

/// The name of PCH LAN device `device` (vendor 8086), if it is one.
pub fn pch_lan_name(device: u16) -> Option<&'static str> {
    PCH_LAN_IDS.iter().find(|(id, _)| *id == device).map(|(_, n)| *n)
}
