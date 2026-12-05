//! HD Audio codec logic for `HDA.EXE`: every codec on the link, every
//! widget of its audio function group, the paths from its output pins to
//! converters — the analog line out, speaker and headphone pins of a codec
//! such as the Realtek ALC256, and the HDMI/DisplayPort pins of a display
//! codec such as Intel's — Pin Sense and the ELD (is a monitor there, and
//! which), the digital converter and the HDMI/DP audio infoframe, and the
//! `SOUND=AUTO|HDMI|ANALOG` choice of `CONFIG.SYS`.
//!
//! Written clean-room from public documents, never from another operating
//! system's driver:
//!
//! - **[HDA]** *Intel High Definition Audio Specification*, revision 1.0a
//!   (2010): STATESTS and the codec addresses (3.3.9), the verb and
//!   response format (7.1-7.3), the parameters (7.3.4: vendor ID, node
//!   count, function group type, audio widget capabilities — type, digital,
//!   connection list, power control, amplifiers —, PCM sizes and rates, pin
//!   capabilities — output, headphone drive, presence detect, trigger
//!   required, HDMI, DisplayPort, EAPD —, amplifier capabilities,
//!   connection list length), the control verbs (connection select,
//!   amplifier gain/mute, converter format and stream/channel, power
//!   state, pin widget control, EAPD, configuration default, Pin Sense
//!   with its Presence Detect and ELD Valid bits, Digital Converter
//!   Control's DigEn, Converter Channel Count, HDMI DIP size/index/data/
//!   transmit control, HDMI ELD data) and the ELD layout (7.3.3.34).
//! - **CEA-861-D** (via [HDA]'s HDMI section): the audio infoframe (type
//!   84h, version 1, 10 bytes; channel count, coding type "refer to stream
//!   header", speaker allocation 00h = front left/right) and its checksum;
//!   **VESA DisplayPort 1.2**: the same infoframe as a secondary data packet
//!   (header 00h, 84h, 1Bh, 44h).
//! - **Realtek ALC256 datasheet** (public): its widget list as the host
//!   tests' model (src/model.rs); **Intel's graphics programmer's reference
//!   manuals, "Audio"** (public, 01.org): the display codec on the same HD
//!   Audio link as the PCH's analog codec, its converters and its HDMI/DP
//!   port pins each able to take any converter, present only while the
//!   display engine's audio is powered — so it may be missing from
//!   STATESTS when the firmware's display set-up left display audio off.
//!
//! Every verb goes through [`Link`], which `HDA.EXE` implements over its
//! command rings and the host tests over a model (src/model.rs).
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(test)]
mod model;
#[cfg(test)]
mod tests;

/// Codec verbs ([HDA] 7.3.3) and parameters (7.3.4).
pub mod verb {
    pub const GET_PARAM: u32 = 0xF00;
    pub const GET_CONN_LIST: u32 = 0xF02;
    pub const GET_POWER_STATE: u32 = 0xF05;
    pub const GET_PIN_SENSE: u32 = 0xF09;
    pub const GET_CONFIG_DEFAULT: u32 = 0xF1C;
    pub const GET_DIP_SIZE: u32 = 0xF2E;
    pub const GET_ELD: u32 = 0xF2F;
    pub const SET_CONN_SELECT: u32 = 0x701;
    pub const SET_POWER_STATE: u32 = 0x705;
    pub const SET_STREAM: u32 = 0x706;
    pub const SET_PIN_CONTROL: u32 = 0x707;
    pub const EXEC_PIN_SENSE: u32 = 0x709;
    pub const SET_EAPD: u32 = 0x70C;
    pub const SET_DIGITAL_1: u32 = 0x70D;
    pub const SET_CHANNEL_COUNT: u32 = 0x72D;
    pub const SET_DIP_INDEX: u32 = 0x730;
    pub const SET_DIP_DATA: u32 = 0x731;
    pub const SET_DIP_XMIT: u32 = 0x732;
    /// 4-bit verbs, 16-bit payload.
    pub const SET_FORMAT: u32 = 0x2;
    pub const SET_AMP: u32 = 0x3;

    pub const P_VENDOR: u32 = 0x00;
    pub const P_NODES: u32 = 0x04;
    pub const P_FG_TYPE: u32 = 0x05;
    pub const P_WIDGET_CAPS: u32 = 0x09;
    pub const P_PCM: u32 = 0x0A;
    pub const P_PIN_CAPS: u32 = 0x0C;
    pub const P_IN_AMP: u32 = 0x0D;
    pub const P_CONN_LEN: u32 = 0x0E;
    pub const P_OUT_AMP: u32 = 0x12;
}
use verb::*;

/// Widget types (audio widget capabilities, bits 23:20).
pub const KIND_OUTPUT: u32 = 0;
pub const KIND_MIXER: u32 = 2;
pub const KIND_SELECTOR: u32 = 3;
pub const KIND_PIN: u32 = 4;

/// Audio widget capabilities.
pub const WCAP_IN_AMP: u32 = 1 << 1;
pub const WCAP_OUT_AMP: u32 = 1 << 2;
pub const WCAP_AMP_OVERRIDE: u32 = 1 << 3;
pub const WCAP_FORMAT_OVERRIDE: u32 = 1 << 4;
pub const WCAP_CONN_LIST: u32 = 1 << 8;
pub const WCAP_DIGITAL: u32 = 1 << 9;
pub const WCAP_POWER: u32 = 1 << 10;
/// Pin capabilities.
pub const PIN_TRIGGER: u32 = 1 << 1;
pub const PIN_PRESENCE: u32 = 1 << 2;
pub const PIN_HP_DRIVE: u32 = 1 << 3;
pub const PIN_OUT: u32 = 1 << 4;
pub const PIN_HDMI: u32 = 1 << 7;
pub const PIN_EAPD: u32 = 1 << 16;
pub const PIN_DP: u32 = 1 << 24;
/// Pin Sense's answer: something is plugged in; the ELD is valid.
pub const SENSE_PRESENT: u32 = 1 << 31;
pub const SENSE_ELD_VALID: u32 = 1 << 30;

/// The rates a converter may offer, in the order of its PCM capability
/// bits; with each the format register's base (44.1 kHz or 48 kHz),
/// multiplier and divisor fields.
pub const RATES: [(u32, u16, u16, u16); 9] = [
    (8000, 0, 0, 5),
    (11025, 1, 0, 3),
    (16000, 0, 0, 2),
    (22050, 1, 0, 1),
    (32000, 0, 1, 2),
    (44100, 1, 0, 0),
    (48000, 0, 0, 0),
    (88200, 1, 1, 0),
    (96000, 0, 1, 0),
];

/// One codec on the link, answering verbs. `HDA.EXE` implements it over
/// its command rings (CORB/RIRB, or the immediate command registers).
pub trait Link {
    /// Send `verb` (12-bit verb and 8-bit payload, or 4-bit verb and
    /// 16-bit payload, as 20 bits) to node `nid` of the codec at `codec`;
    /// its answer, or `None` if none came.
    fn verb(&mut self, codec: u8, nid: u8, verb: u32) -> Option<u32>;
    /// Wait about `us` microseconds (polling a codec's power state).
    fn wait_us(&mut self, _us: u32) {}
}

fn param(l: &mut dyn Link, codec: u8, nid: u8, p: u32) -> u32 {
    l.verb(codec, nid, (GET_PARAM << 8) | p).unwrap_or(0)
}

fn set12(l: &mut dyn Link, codec: u8, nid: u8, v: u32, payload: u8) {
    let _ = l.verb(codec, nid, (v << 8) | u32::from(payload));
}

fn set4(l: &mut dyn Link, codec: u8, nid: u8, v: u32, payload: u16) {
    let _ = l.verb(codec, nid, (v << 16) | u32::from(payload));
}

/// A widget of an audio function group, as its parameters describe it.
#[derive(Clone, Debug)]
pub struct Widget {
    pub nid: u8,
    pub kind: u32,
    pub caps: u32,
    pub conns: Vec<u8>,
    pub pin_caps: u32,
    pub config: u32,
    pub in_amp: u32,
    pub out_amp: u32,
    /// A converter's PCM sizes and rates (the function group's when it
    /// does not override them); 0 for other widgets.
    pub pcm: u32,
}

impl Widget {
    pub fn digital(&self) -> bool {
        self.caps & WCAP_DIGITAL != 0
    }
}

/// What an output pin is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jack {
    LineOut,
    Speaker,
    Headphones,
    /// An output pin whose configuration names none of the three above.
    Output,
    /// An HDMI or DisplayPort pin of a display codec.
    Digital,
}

/// Whether something is plugged into a pin (Pin Sense).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    /// The pin cannot tell (no presence detect).
    Unknown,
    Absent,
    Present,
}

/// What a display's ELD says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    /// The monitor's name (from its EDID), possibly empty.
    pub name: String,
    /// Connected by DisplayPort (else HDMI).
    pub dp: bool,
    /// How many audio formats (short audio descriptors) it lists.
    pub sads: u8,
}

/// An output pin and its path to a converter.
#[derive(Clone, Debug)]
pub struct Output {
    pub pin: u8,
    pub jack: Jack,
    /// From the pin to the converter: each widget with the connection
    /// taken (the converter's index unused).
    pub path: Vec<(u8, usize)>,
    pub dac: u8,
    /// The 16-bit rates the converter offers (PCM capability bits 8:0).
    pub rates: u32,
    /// The pin's configuration does not say "no physical connection".
    pub connected: bool,
    pub presence: Presence,
    /// For a digital pin with a valid ELD: the monitor.
    pub monitor: Option<Monitor>,
}

impl Output {
    pub fn digital(&self) -> bool {
        self.jack == Jack::Digital
    }

    /// "speaker", "headphones", "HDMI", "DP", "HDMI/DP", ...
    pub fn label(&self, pin_caps: u32) -> &'static str {
        match self.jack {
            Jack::LineOut => "line out",
            Jack::Speaker => "speaker",
            Jack::Headphones => "headphones",
            Jack::Output => "output",
            Jack::Digital => match (
                &self.monitor,
                pin_caps & PIN_HDMI != 0,
                pin_caps & PIN_DP != 0,
            ) {
                (Some(m), _, _) if m.dp => "DP",
                (Some(_), _, _) => "HDMI",
                (None, true, true) => "HDMI/DP",
                (None, false, true) => "DP",
                _ => "HDMI",
            },
        }
    }
}

/// A codec on the link: its address, IDs, widgets and outputs.
#[derive(Clone, Debug)]
pub struct Codec {
    pub addr: u8,
    pub vendor: u32,
    pub afg: u8,
    pub widgets: Vec<Widget>,
    pub outputs: Vec<Output>,
}

impl Codec {
    pub fn widget(&self, nid: u8) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.nid == nid)
    }

    /// A display codec: it has HDMI or DisplayPort output pins.
    pub fn display(&self) -> bool {
        self.outputs.iter().any(Output::digital)
    }

    pub fn analog(&self) -> bool {
        self.outputs.iter().any(|o| !o.digital())
    }

    /// An output's name, e.g. `speaker` or `HDMI "LG TV"`.
    pub fn output_name(&self, o: &Output) -> String {
        let caps = self.widget(o.pin).map_or(0, |w| w.pin_caps);
        match &o.monitor {
            Some(m) if !m.name.is_empty() => format!("{} \"{}\"", o.label(caps), m.name),
            _ => String::from(o.label(caps)),
        }
    }

    /// One line for the boot log: the codec, its widgets and its outputs.
    pub fn summary(&self) -> String {
        let mut s = format!(
            "codec {}: {:04x}:{:04x}, {} widgets",
            self.addr,
            self.vendor >> 16,
            self.vendor & 0xFFFF,
            self.widgets.len()
        );
        if self.outputs.is_empty() {
            s.push_str(", no output");
        }
        for o in &self.outputs {
            s.push_str(&format!(
                ", {} (pin {:#04x} <- {:#04x}",
                self.output_name(o),
                o.pin,
                o.dac
            ));
            match o.presence {
                Presence::Present => s.push_str(if o.digital() {
                    ", monitor present"
                } else {
                    ", plugged in"
                }),
                Presence::Absent if o.digital() => s.push_str(", no monitor"),
                _ => {}
            }
            s.push(')');
        }
        s
    }
}

/// The connection list of `nid` (short and long forms, ranges expanded).
fn connections(l: &mut dyn Link, codec: u8, nid: u8) -> Vec<u8> {
    let len = param(l, codec, nid, P_CONN_LEN);
    let count = (len & 0x7F) as usize;
    let long = len & 0x80 != 0;
    let per = if long { 2 } else { 4 };
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < count {
        let word = l
            .verb(codec, nid, (GET_CONN_LIST << 8) | i as u32)
            .unwrap_or(0);
        for j in 0..per {
            if i + j >= count {
                break;
            }
            let (entry, range) = if long {
                let e = (word >> (16 * j)) & 0xFFFF;
                ((e & 0x7FFF) as u8, e & 0x8000 != 0)
            } else {
                let e = (word >> (8 * j)) & 0xFF;
                ((e & 0x7F) as u8, e & 0x80 != 0)
            };
            match (range, out.last().copied()) {
                (true, Some(prev)) if entry > prev => out.extend(prev + 1..=entry),
                _ => out.push(entry),
            }
        }
        i += per;
    }
    out
}

/// From a pin down to a converter of the same kind (analog or digital):
/// the widgets on the way, each with the index of the connection taken.
/// Converters in `avoid` are passed over.
pub fn path_to_dac(
    widgets: &[Widget],
    nid: u8,
    digital: bool,
    avoid: &[u8],
    depth: usize,
    seen: &mut Vec<u8>,
) -> Option<Vec<(u8, usize)>> {
    let w = widgets.iter().find(|w| w.nid == nid)?;
    if w.kind == KIND_OUTPUT {
        return (w.digital() == digital && !avoid.contains(&nid)).then(|| vec![(nid, 0)]);
    }
    if depth > 6 || seen.contains(&nid) {
        return None;
    }
    if !(w.kind == KIND_PIN || w.kind == KIND_MIXER || w.kind == KIND_SELECTOR) {
        return None;
    }
    seen.push(nid);
    for (i, &next) in w.conns.iter().enumerate() {
        if let Some(mut rest) = path_to_dac(widgets, next, digital, avoid, depth + 1, seen) {
            rest.insert(0, (nid, i));
            return Some(rest);
        }
    }
    None
}

fn is_output_pin(w: &Widget) -> bool {
    w.kind == KIND_PIN && w.pin_caps & PIN_OUT != 0
}

/// An HDMI or DisplayPort output pin.
pub fn is_display_pin(w: &Widget) -> bool {
    is_output_pin(w) && w.digital() && w.pin_caps & (PIN_HDMI | PIN_DP) != 0
}

fn jack(config: u32) -> Jack {
    match (config >> 20) & 0xF {
        0 => Jack::LineOut,
        1 => Jack::Speaker,
        2 => Jack::Headphones,
        _ => Jack::Output,
    }
}

/// Read the codec at `addr`: its audio function group (powered to D0),
/// every widget, the outputs and their paths, and what its pins sense.
/// `None` if it does not answer or has no audio function group.
pub fn read_codec(l: &mut dyn Link, addr: u8) -> Option<Codec> {
    let vendor = l.verb(addr, 0, (GET_PARAM << 8) | P_VENDOR)?;
    let nodes = param(l, addr, 0, P_NODES);
    let (first, count) = (((nodes >> 16) & 0xFF) as u8, (nodes & 0xFF) as u8);
    let afg =
        (first..first.saturating_add(count)).find(|&n| param(l, addr, n, P_FG_TYPE) & 0xFF == 1)?;
    set12(l, addr, afg, SET_POWER_STATE, 0);
    // Up to 10 ms to reach D0. A codec that does not answer the question
    // is taken to be up.
    for _ in 0..100 {
        match l.verb(addr, afg, GET_POWER_STATE << 8) {
            Some(r) if (r >> 4) & 0xF != 0 => l.wait_us(100),
            _ => break,
        }
    }
    let default_out = param(l, addr, afg, P_OUT_AMP);
    let default_in = param(l, addr, afg, P_IN_AMP);
    let default_pcm = param(l, addr, afg, P_PCM);
    let nodes = param(l, addr, afg, P_NODES);
    let (first, count) = (((nodes >> 16) & 0xFF) as u8, (nodes & 0xFF) as u8);
    let mut widgets = Vec::new();
    for nid in first..first.saturating_add(count) {
        let caps = param(l, addr, nid, P_WIDGET_CAPS);
        let kind = (caps >> 20) & 0xF;
        let amp_override = caps & WCAP_AMP_OVERRIDE != 0;
        let conns = if caps & WCAP_CONN_LIST != 0 {
            connections(l, addr, nid)
        } else {
            Vec::new()
        };
        let (pin_caps, config) = if kind == KIND_PIN {
            (
                param(l, addr, nid, P_PIN_CAPS),
                l.verb(addr, nid, GET_CONFIG_DEFAULT << 8).unwrap_or(0),
            )
        } else {
            (0, 0)
        };
        let pcm = if kind == KIND_OUTPUT {
            let own = if caps & WCAP_FORMAT_OVERRIDE != 0 {
                param(l, addr, nid, P_PCM)
            } else {
                0
            };
            if own == 0 {
                default_pcm
            } else {
                own
            }
        } else {
            0
        };
        widgets.push(Widget {
            nid,
            kind,
            caps,
            conns,
            pin_caps,
            config,
            in_amp: if amp_override {
                param(l, addr, nid, P_IN_AMP)
            } else {
                default_in
            },
            out_amp: if amp_override {
                param(l, addr, nid, P_OUT_AMP)
            } else {
                default_out
            },
            pcm,
        });
    }
    let mut codec = Codec {
        addr,
        vendor,
        afg,
        outputs: find_outputs(&widgets),
        widgets,
    };
    sense(l, &mut codec);
    Some(codec)
}

/// The codec addresses STATESTS reports present (bits 14:0).
pub fn present(statests: u16) -> Vec<u8> {
    (0..15u8).filter(|&a| statests & (1 << a) != 0).collect()
}

/// Read every codec STATESTS reports ([`read_codec`]); those that do not
/// answer or have no audio function group are left out.
pub fn walk(l: &mut dyn Link, statests: u16) -> Vec<Codec> {
    present(statests)
        .into_iter()
        .filter_map(|a| read_codec(l, a))
        .collect()
}

/// What the boot log says about HDMI/DP when it cannot be used as is: on
/// an Intel controller (a PCH) with no display codec on the link — it
/// only shows once the display engine powers display audio —
/// [`NO_DISPLAY_CODEC`]; with a display codec but no monitor sensed on any
/// of its pins, [`NO_MONITOR_SENSED`] (on Intel graphics it is the display
/// driver that tells the codec a monitor is there and gives it the ELD);
/// on another controller without HDMI/DP pins, that it has none. `None`
/// when a display pin senses a monitor.
pub fn display_note(codecs: &[Codec], controller_vendor: u16) -> Option<&'static str> {
    let display = codecs.iter().any(Codec::display);
    let sensed = codecs
        .iter()
        .flat_map(|c| c.outputs.iter())
        .any(|o| o.digital() && o.presence == Presence::Present);
    match (display, sensed, controller_vendor == 0x8086) {
        (_, true, _) => None,
        (true, false, _) => Some(NO_MONITOR_SENSED),
        (false, _, true) => Some(NO_DISPLAY_CODEC),
        (false, _, false) => Some("no HDMI/DP output on this controller"),
    }
}

/// The outputs of a function group's widgets: connected analog line out,
/// speaker and headphone pins (any analog output pin if it names none),
/// then every HDMI/DisplayPort pin, each with its path to a converter. A
/// digital pin takes a converter no earlier digital pin took, when it can.
pub fn find_outputs(widgets: &[Widget]) -> Vec<Output> {
    let analog = |w: &&Widget| is_output_pin(w) && !w.digital();
    let mut pins: Vec<&Widget> = widgets
        .iter()
        .filter(analog)
        .filter(|w| w.config >> 30 != 1 && (w.config >> 20) & 0xF <= 2)
        .collect();
    if pins.is_empty() {
        pins = widgets.iter().filter(analog).collect();
    }
    let mut outputs = Vec::new();
    for w in pins {
        let Some(path) = path_to_dac(widgets, w.nid, false, &[], 0, &mut Vec::new()) else {
            continue;
        };
        outputs.push(output(widgets, w, path, jack(w.config)));
    }
    let mut taken: Vec<u8> = Vec::new();
    for w in widgets.iter().filter(|w| is_display_pin(w)) {
        let path = path_to_dac(widgets, w.nid, true, &taken, 0, &mut Vec::new())
            .or_else(|| path_to_dac(widgets, w.nid, true, &[], 0, &mut Vec::new()));
        let Some(path) = path else { continue };
        let out = output(widgets, w, path, Jack::Digital);
        taken.push(out.dac);
        outputs.push(out);
    }
    outputs
}

fn output(widgets: &[Widget], pin: &Widget, path: Vec<(u8, usize)>, jack: Jack) -> Output {
    let dac = path.last().map_or(0, |p| p.0);
    let pcm = widgets.iter().find(|w| w.nid == dac).map_or(0, |w| w.pcm);
    Output {
        pin: pin.nid,
        jack,
        path,
        dac,
        // 16-bit samples are required.
        rates: if pcm & (1 << 17) != 0 { pcm & 0x1FF } else { 0 },
        connected: pin.config >> 30 != 1,
        presence: Presence::Unknown,
        monitor: None,
    }
}

/// Ask each output pin that can tell whether something is plugged in
/// (Pin Sense), and for a display pin with a valid ELD, which monitor.
pub fn sense(l: &mut dyn Link, codec: &mut Codec) {
    let addr = codec.addr;
    for i in 0..codec.outputs.len() {
        let pin = codec.outputs[i].pin;
        let caps = codec.widget(pin).map_or(0, |w| w.pin_caps);
        if caps & PIN_PRESENCE == 0 {
            continue;
        }
        if caps & PIN_TRIGGER != 0 {
            set12(l, addr, pin, EXEC_PIN_SENSE, 0);
        }
        let r = l.verb(addr, pin, GET_PIN_SENSE << 8).unwrap_or(0);
        let present = r & SENSE_PRESENT != 0;
        let out = &mut codec.outputs[i];
        out.presence = if present {
            Presence::Present
        } else {
            Presence::Absent
        };
        out.monitor = if out.digital() && present && r & SENSE_ELD_VALID != 0 {
            read_eld(l, addr, pin)
        } else {
            None
        };
    }
}

/// Read a display pin's ELD buffer and parse it.
fn read_eld(l: &mut dyn Link, codec: u8, pin: u8) -> Option<Monitor> {
    let size = (l.verb(codec, pin, (GET_DIP_SIZE << 8) | 0x08).unwrap_or(0) & 0xFF) as usize;
    let byte = |l: &mut dyn Link, at: usize| -> Option<u8> {
        let r = l.verb(codec, pin, (GET_ELD << 8) | at as u32)?;
        (r & 0x8000_0000 != 0).then_some(r as u8)
    };
    let mut eld = Vec::new();
    for at in 0..4 {
        eld.push(byte(l, at)?);
    }
    let mut total = 4 + usize::from(eld[2]) * 4;
    if size != 0 {
        total = total.min(size);
    }
    for at in 4..total.min(256) {
        eld.push(byte(l, at)?);
    }
    parse_eld(&eld)
}

/// The ELD ([HDA] 7.3.3.34): version 2 (bits 7:3 of byte 0), the baseline
/// block from byte 4 — the monitor name's length (byte 4, bits 4:0), the
/// count of short audio descriptors and the connection type (byte 5,
/// bits 7:4 and 3:2: 0 HDMI, 1 DisplayPort) — and the name from byte 20.
pub fn parse_eld(eld: &[u8]) -> Option<Monitor> {
    if eld.len() < 20 || eld[0] >> 3 != 2 {
        return None;
    }
    let mnl = usize::from(eld[4] & 0x1F).min(16);
    let name: String = eld
        .get(20..20 + mnl)
        .unwrap_or(&[])
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| {
            if (0x20..0x7F).contains(&b) {
                b as char
            } else {
                '?'
            }
        })
        .collect();
    Some(Monitor {
        name: String::from(name.trim()),
        dp: (eld[5] >> 2) & 3 == 1,
        sads: eld[5] >> 4,
    })
}

/// The audio infoframe for `channels` channels of PCM, as the codec's DIP
/// buffer takes it: HDMI's (header 84h 01h 0Ah, checksum, 10 data bytes)
/// or DisplayPort's secondary data packet (header 00h 84h 1Bh 44h, the
/// same data bytes). Coding type and sample size/rate "refer to the
/// stream header"; speaker allocation 00h (front left and right).
pub fn infoframe(dp: bool, channels: u8) -> Vec<u8> {
    let mut data = [0u8; 10];
    data[0] = channels.clamp(2, 8) - 1;
    if dp {
        let mut f = vec![0x00, 0x84, 0x1B, 0x44];
        f.extend_from_slice(&data);
        return f;
    }
    let mut f = vec![0x84, 0x01, 0x0A, 0x00];
    f.extend_from_slice(&data);
    let sum = f.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    f[3] = 0u8.wrapping_sub(sum);
    f
}

/// The 0 dB step of an amplifier, unmuted.
fn amp_0db(caps: u32) -> u16 {
    (caps & 0x7F) as u16
}

/// Set an output's path up: each widget powered, the connection taken
/// selected, amplifiers unmuted at 0 dB, the pin enabled (headphone drive,
/// EAPD). For a display pin also the digital converter (DigEn), its
/// channel count (2) and the audio infoframe, sent every frame.
pub fn prepare(l: &mut dyn Link, codec: &Codec, out: &Output) {
    let addr = codec.addr;
    for (step, &(nid, index)) in out.path.iter().enumerate() {
        let Some(w) = codec.widget(nid) else { continue };
        if w.caps & WCAP_POWER != 0 {
            set12(l, addr, nid, SET_POWER_STATE, 0);
        }
        let last = step + 1 == out.path.len();
        if !last && w.conns.len() > 1 && w.kind != KIND_MIXER {
            set12(l, addr, nid, SET_CONN_SELECT, index as u8);
        }
        if !last && w.kind == KIND_MIXER && w.caps & WCAP_IN_AMP != 0 {
            set4(
                l,
                addr,
                nid,
                SET_AMP,
                0x7000 | ((index as u16) << 8) | amp_0db(w.in_amp),
            );
        }
        if w.caps & WCAP_OUT_AMP != 0 {
            set4(l, addr, nid, SET_AMP, 0xB000 | amp_0db(w.out_amp));
        }
        if w.kind == KIND_PIN {
            let hp = (w.config >> 20) & 0xF == 2 && w.pin_caps & PIN_HP_DRIVE != 0 && !w.digital();
            set12(l, addr, nid, SET_PIN_CONTROL, if hp { 0xC0 } else { 0x40 });
            if w.pin_caps & PIN_EAPD != 0 {
                set12(l, addr, nid, SET_EAPD, 0x02);
            }
        }
        if last && out.digital() {
            set12(l, addr, nid, SET_DIGITAL_1, 0x01);
            set12(l, addr, nid, SET_CHANNEL_COUNT, 1);
        }
    }
    if out.digital() {
        let caps = codec.widget(out.pin).map_or(0, |w| w.pin_caps);
        let dp = match &out.monitor {
            Some(m) => m.dp,
            None => caps & PIN_HDMI == 0,
        };
        let frame = infoframe(dp, 2);
        let room = (l.verb(addr, out.pin, GET_DIP_SIZE << 8).unwrap_or(0) & 0xFF) as usize;
        set12(l, addr, out.pin, SET_DIP_XMIT, 0x00);
        set12(l, addr, out.pin, SET_DIP_INDEX, 0x00);
        let n = if room == 0 {
            frame.len()
        } else {
            frame.len().min(room)
        };
        for &b in &frame[..n] {
            set12(l, addr, out.pin, SET_DIP_DATA, b);
        }
        set12(l, addr, out.pin, SET_DIP_XMIT, 0xC0);
    }
}

/// Feed an output's converter from stream `tag` in `format` (tag 0: stop).
pub fn route(l: &mut dyn Link, codec: u8, out: &Output, format: u16, tag: u8) {
    if tag != 0 {
        set4(l, codec, out.dac, SET_FORMAT, format);
    }
    set12(l, codec, out.dac, SET_STREAM, tag << 4);
}

/// The format register's value for `rate`, 16-bit stereo.
pub fn format_for(rate: u32) -> Option<u16> {
    let &(_, base44, mult, div) = RATES.iter().find(|r| r.0 == rate)?;
    Some((base44 << 14) | (mult << 11) | (div << 8) | (1 << 4) | 1)
}

/// The rate to mix at from a mask of offered rates: 48 kHz if offered,
/// else 44.1 kHz, else the highest; 0 if none.
pub fn mix_rate(mask: u32) -> u32 {
    let offered = |r: u32| {
        RATES
            .iter()
            .position(|x| x.0 == r)
            .is_some_and(|i| mask & (1 << i) != 0)
    };
    [48000, 44100]
        .into_iter()
        .find(|&r| offered(r))
        .or_else(|| RATES.iter().rev().map(|x| x.0).find(|&r| offered(r)))
        .unwrap_or(0)
}

/// Whether `rate` is in a mask of offered rates.
pub fn offers(mask: u32, rate: u32) -> bool {
    RATES
        .iter()
        .position(|x| x.0 == rate)
        .is_some_and(|i| mask & (1 << i) != 0)
}

/// `CONFIG.SYS`'s `SOUND=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// HDMI/DP when a monitor is present on one, else analog.
    Auto,
    /// HDMI/DP whenever a display codec has a pin; analog only without.
    Hdmi,
    /// The analog outputs (line out, speaker, headphones).
    Analog,
}

impl Sound {
    pub fn name(self) -> &'static str {
        match self {
            Sound::Auto => "AUTO",
            Sound::Hdmi => "HDMI",
            Sound::Analog => "ANALOG",
        }
    }
}

/// The `SOUND=` setting in a `CONFIG.SYS`'s text (the last line wins;
/// `;` and `REM` lines skipped; any case). `AUTO` without a line. A value
/// not understood gives `AUTO` and the value, to report.
pub fn sound_setting(config: &str) -> (Sound, Option<String>) {
    let mut out = (Sound::Auto, None);
    for raw in config.lines() {
        let line = raw.trim();
        if line.starts_with(';') || line.to_ascii_uppercase().starts_with("REM") {
            continue;
        }
        let Some(eq) = line.find('=') else { continue };
        if !line[..eq].trim().eq_ignore_ascii_case("SOUND") {
            continue;
        }
        let value = line[eq + 1..].trim();
        out = match value.to_ascii_uppercase().as_str() {
            "AUTO" | "" => (Sound::Auto, None),
            "HDMI" | "DP" | "DISPLAYPORT" | "TV" => (Sound::Hdmi, None),
            "ANALOG" | "ANALOGUE" | "SPEAKER" | "JACK" => (Sound::Analog, None),
            _ => (Sound::Auto, Some(String::from(value))),
        };
    }
    out
}

/// What to play through: (codec index, output index) pairs, digital or
/// analog, the rate, and why, for the boot log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub digital: bool,
    pub picks: Vec<(usize, usize)>,
    pub rate: u32,
    pub why: String,
}

/// The message when no codec has an HDMI/DP pin.
pub const NO_DISPLAY_CODEC: &str =
    "no display codec (display audio not enabled by the firmware, or none on this machine): HDMI sound unavailable";

/// The message when a display codec is there but none of its pins senses
/// a monitor.
pub const NO_MONITOR_SENSED: &str = "no monitor sensed on HDMI/DP (on Intel graphics the display driver \
     reports monitors to the display codec, which the firmware's framebuffer may not do): SOUND=HDMI sends sound there anyway";

/// Choose the outputs for `sound` among `codecs`' (sensed): see [`Sound`].
/// Analog means every analog output of the first codec that has one.
/// `None` if there is no output at all.
pub fn choose(sound: Sound, codecs: &[Codec]) -> Option<Plan> {
    let mut analog = Vec::new();
    if let Some(ci) = codecs.iter().position(Codec::analog) {
        for (oi, o) in codecs[ci].outputs.iter().enumerate() {
            if !o.digital() {
                analog.push((ci, oi));
            }
        }
    }
    let mut present = Vec::new();
    let mut wired = Vec::new();
    let mut every = Vec::new();
    for (ci, c) in codecs.iter().enumerate() {
        for (oi, o) in c.outputs.iter().enumerate() {
            if !o.digital() {
                continue;
            }
            every.push((ci, oi));
            if o.connected {
                wired.push((ci, oi));
            }
            if o.presence == Presence::Present {
                present.push((ci, oi));
            }
        }
    }
    let digital_any = if wired.is_empty() {
        every.clone()
    } else {
        wired
    };
    let names = |picks: &[(usize, usize)]| -> String {
        let v: Vec<String> = picks
            .iter()
            .map(|&(ci, oi)| {
                let c = &codecs[ci];
                format!(
                    "codec {} pin {:#04x} {}",
                    c.addr,
                    c.outputs[oi].pin,
                    c.output_name(&c.outputs[oi])
                )
            })
            .collect();
        v.join(", ")
    };
    let no_display = every.is_empty();
    let (digital, picks, why) = match sound {
        Sound::Auto | Sound::Hdmi if !present.is_empty() => (
            true,
            present.clone(),
            format!("HDMI/DP: a monitor is present on {}", names(&present)),
        ),
        Sound::Auto if !analog.is_empty() => (
            false,
            analog.clone(),
            String::from(if no_display {
                "analog (no HDMI/DP output)"
            } else {
                "analog (no monitor sensed on HDMI/DP)"
            }),
        ),
        Sound::Hdmi if !digital_any.is_empty() => (
            true,
            digital_any.clone(),
            format!(
                "HDMI/DP as asked, though no monitor is sensed: {}",
                names(&digital_any)
            ),
        ),
        Sound::Hdmi if !analog.is_empty() => (
            false,
            analog.clone(),
            String::from("analog instead: there is no HDMI/DP output (no display codec)"),
        ),
        Sound::Analog if !analog.is_empty() => {
            (false, analog.clone(), String::from("analog, as asked"))
        }
        _ if !present.is_empty() => (
            true,
            present.clone(),
            format!("HDMI/DP (there is no analog output): {}", names(&present)),
        ),
        _ if !digital_any.is_empty() => (
            true,
            digital_any.clone(),
            format!(
                "HDMI/DP (there is no analog output; no monitor sensed): {}",
                names(&digital_any)
            ),
        ),
        _ => return None,
    };
    // One rate for every converter fed: the rates they share; if they
    // share none, the first output alone.
    let mask = picks
        .iter()
        .fold(0x1FF, |m, &(ci, oi)| m & codecs[ci].outputs[oi].rates);
    let (picks, mask) = if mix_rate(mask) == 0 {
        let first = picks[0];
        (vec![first], codecs[first.0].outputs[first.1].rates)
    } else {
        (picks, mask)
    };
    let rate = mix_rate(mask);
    if rate == 0 {
        return None;
    }
    Some(Plan {
        digital,
        picks,
        rate,
        why,
    })
}
