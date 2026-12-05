//! A model of an HD Audio link for the host tests: codecs that answer
//! parameters, connection lists, configuration defaults, Pin Sense, the
//! DIP size and the ELD, and record every "set" verb sent to them.
//!
//! Two codecs, as the ThinkCentre M70q Gen 3 carries them on its PCH's HD
//! Audio link:
//!
//! - a **Realtek ALC256** after its public datasheet's widget list (the
//!   node numbers the datasheet uses: DACs 02h/03h, ADCs 08h/09h, the
//!   output mixers 0Ch/0Dh, the loopback mixer 0Bh, the S/PDIF converter
//!   06h, pins 12h-21h with the speaker at 14h, headphones at 21h, the
//!   S/PDIF out pin at 1Eh). Capability and configuration values are
//!   representative of what such a codec reports (an internal speaker,
//!   fixed; a headphone jack; unused pins "no physical connection"), not
//!   a dump of the M70q's: its boot log is the real one.
//! - an **Intel display codec** after Intel's graphics programmer's
//!   reference manuals' "Audio" description: digital converters 02h-04h,
//!   three port pins 05h-07h able to take any of them (HDMI and DP
//!   capable, presence detect, ELD), and a vendor-defined widget 08h.
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::verb::*;
use crate::Link;

#[derive(Clone, Default)]
pub struct Node {
    pub params: BTreeMap<u32, u32>,
    pub conns: Vec<u8>,
    pub config: u32,
    pub sense: u32,
    pub eld: Vec<u8>,
    pub dip_size: u32,
}

#[derive(Clone, Default)]
pub struct ModelCodec {
    pub nodes: BTreeMap<u8, Node>,
}

#[derive(Default)]
pub struct Model {
    pub codecs: BTreeMap<u8, ModelCodec>,
    /// Every verb that is not a "get", as (codec, nid, verb, payload).
    pub sets: Vec<(u8, u8, u32, u32)>,
    /// How many times a Pin Sense was executed.
    pub pin_sense_runs: usize,
}

impl Model {
    pub fn node(&mut self, codec: u8, nid: u8) -> &mut Node {
        self.codecs
            .get_mut(&codec)
            .unwrap()
            .nodes
            .get_mut(&nid)
            .unwrap()
    }

    /// The 12-bit "set" verbs sent to (codec, nid) with this verb, their
    /// payloads in order.
    pub fn sent(&self, codec: u8, nid: u8, verb: u32) -> Vec<u32> {
        self.sets
            .iter()
            .filter(|s| s.0 == codec && s.1 == nid && s.2 == verb)
            .map(|s| s.3)
            .collect()
    }
}

impl Link for Model {
    fn verb(&mut self, codec: u8, nid: u8, verb: u32) -> Option<u32> {
        let c = self.codecs.get(&codec)?;
        let n = c.nodes.get(&nid);
        let v12 = verb >> 8;
        let payload = verb & 0xFF;
        if verb >> 16 == SET_FORMAT || verb >> 16 == SET_AMP {
            self.sets.push((codec, nid, verb >> 16, verb & 0xFFFF));
            return Some(0);
        }
        let n = match n {
            Some(n) => n,
            None => return Some(0),
        };
        let answer = match v12 {
            GET_PARAM => n.params.get(&payload).copied().unwrap_or(0),
            GET_CONN_LIST => {
                // Short form: four entries per answer from index `payload`.
                let mut word = 0;
                for j in 0..4 {
                    if let Some(&e) = n.conns.get(payload as usize + j) {
                        word |= u32::from(e) << (8 * j);
                    }
                }
                word
            }
            GET_CONFIG_DEFAULT => n.config,
            GET_POWER_STATE => 0x00, // in D0 at once
            GET_PIN_SENSE => n.sense,
            GET_DIP_SIZE => {
                if payload & 0x08 != 0 {
                    n.eld.len() as u32
                } else {
                    n.dip_size
                }
            }
            GET_ELD => match n.eld.get(payload as usize) {
                Some(&b) if n.sense & crate::SENSE_ELD_VALID != 0 => 0x8000_0000 | u32::from(b),
                _ => 0,
            },
            _ => {
                if v12 == EXEC_PIN_SENSE {
                    self.pin_sense_runs += 1;
                }
                self.sets.push((codec, nid, v12, payload));
                0
            }
        };
        Some(answer)
    }
}

fn node(params: &[(u32, u32)], conns: &[u8], config: u32) -> Node {
    Node {
        params: params.iter().copied().collect(),
        conns: conns.to_vec(),
        config,
        ..Node::default()
    }
}

/// Widget capability words.
const DAC: u32 = 0x0000_0405; // output converter, stereo, out amp, power control
const DIG_CVT: u32 = 0x0000_0611; // output converter, digital, format override, power, stereo
const ADC: u32 = 0x0010_051B; // input converter, conn list, power
const MIXER: u32 = 0x0020_010B; // mixer, conn list, in amp, override
const PIN: u32 = 0x0040_058D; // pin, conn list, unsol, power, out amp, override, stereo
const DIG_PIN: u32 = 0x0040_0785; // pin, digital, conn list, unsol, power, out amp, stereo
const IN_PIN: u32 = 0x0040_0481; // pin, input only
const VENDOR: u32 = 0x00F0_0000;
const UNUSED: u32 = 0x4111_11F0; // "no physical connection"

/// A Realtek ALC256 (10EC:0256), see the module's notes.
pub fn alc256() -> ModelCodec {
    let mut nodes = BTreeMap::new();
    nodes.insert(
        0,
        node(&[(P_VENDOR, 0x10EC_0256), (P_NODES, 0x0001_0001)], &[], 0),
    );
    nodes.insert(
        1,
        node(
            &[
                (P_FG_TYPE, 0x0000_0101),
                (P_NODES, 0x0002_0020), // 02h..21h
                (P_PCM, 0x000E_0560),   // 16/20/24-bit; 44.1, 48, 96, 192 kHz
                (P_OUT_AMP, 0x0002_5757),
                (P_IN_AMP, 0x8003_0303),
            ],
            &[],
            0,
        ),
    );
    for nid in 0x02..=0x21u8 {
        nodes.insert(nid, node(&[(P_WIDGET_CAPS, VENDOR)], &[], 0));
    }
    nodes.insert(2, node(&[(P_WIDGET_CAPS, DAC)], &[], 0));
    nodes.insert(3, node(&[(P_WIDGET_CAPS, DAC)], &[], 0));
    nodes.insert(
        6,
        node(&[(P_WIDGET_CAPS, DIG_CVT), (P_PCM, 0x001E_07F0)], &[], 0),
    );
    nodes.insert(
        8,
        node(&[(P_WIDGET_CAPS, ADC), (P_CONN_LEN, 1)], &[0x23], 0),
    );
    nodes.insert(
        9,
        node(&[(P_WIDGET_CAPS, ADC), (P_CONN_LEN, 1)], &[0x22], 0),
    );
    nodes.insert(
        0x0B,
        node(
            &[
                (P_WIDGET_CAPS, MIXER),
                (P_CONN_LEN, 5),
                (P_IN_AMP, 0x8005_1F17),
            ],
            &[0x18, 0x19, 0x1A, 0x1B, 0x1D],
            0,
        ),
    );
    nodes.insert(
        0x0C,
        node(
            &[
                (P_WIDGET_CAPS, MIXER),
                (P_CONN_LEN, 2),
                (P_IN_AMP, 0x8000_0000),
            ],
            &[0x02, 0x0B],
            0,
        ),
    );
    nodes.insert(
        0x0D,
        node(
            &[
                (P_WIDGET_CAPS, MIXER),
                (P_CONN_LEN, 2),
                (P_IN_AMP, 0x8000_0000),
            ],
            &[0x03, 0x0B],
            0,
        ),
    );
    nodes.insert(
        0x12,
        node(
            &[(P_WIDGET_CAPS, IN_PIN), (P_PIN_CAPS, 0x0000_0020)],
            &[],
            0x90A6_0130,
        ),
    );
    nodes.insert(
        0x13,
        node(
            &[(P_WIDGET_CAPS, IN_PIN), (P_PIN_CAPS, 0x0000_0020)],
            &[],
            UNUSED,
        ),
    );
    let out_pin = |pin_caps: u32, conn: u8, config: u32| {
        node(
            &[
                (P_WIDGET_CAPS, PIN),
                (P_PIN_CAPS, pin_caps),
                (P_CONN_LEN, 1),
                (P_OUT_AMP, 0x8000_0000),
            ],
            &[conn],
            config,
        )
    };
    // The internal speaker (fixed, EAPD) and the headphone jack (HP drive,
    // presence detect).
    nodes.insert(0x14, out_pin(0x0001_0014, 0x0C, 0x9017_0110));
    nodes.insert(0x21, out_pin(0x0001_001C, 0x0D, 0x0221_1020));
    // Microphone and line pins, unused or input.
    nodes.insert(
        0x18,
        node(
            &[(P_WIDGET_CAPS, IN_PIN), (P_PIN_CAPS, 0x0000_3724)],
            &[],
            UNUSED,
        ),
    );
    nodes.insert(
        0x19,
        node(
            &[(P_WIDGET_CAPS, IN_PIN), (P_PIN_CAPS, 0x0000_3724)],
            &[],
            0x02A1_1030,
        ),
    );
    nodes.insert(0x1A, out_pin(0x0000_3734, 0x0C, UNUSED));
    nodes.insert(0x1B, out_pin(0x0001_3734, 0x0D, UNUSED));
    nodes.insert(
        0x1D,
        node(
            &[(P_WIDGET_CAPS, IN_PIN), (P_PIN_CAPS, 0x0000_0020)],
            &[],
            0x4066_852D,
        ),
    );
    // S/PDIF out: a digital pin, not HDMI/DP.
    nodes.insert(
        0x1E,
        node(
            &[
                (P_WIDGET_CAPS, DIG_PIN),
                (P_PIN_CAPS, 0x0000_0014),
                (P_CONN_LEN, 1),
            ],
            &[0x06],
            UNUSED,
        ),
    );
    ModelCodec { nodes }
}

/// An Intel display codec (8086:2815 here), see the module's notes. No
/// monitor on any port.
pub fn intel_display() -> ModelCodec {
    let mut nodes = BTreeMap::new();
    nodes.insert(
        0,
        node(&[(P_VENDOR, 0x8086_2815), (P_NODES, 0x0001_0001)], &[], 0),
    );
    nodes.insert(
        1,
        node(
            &[
                (P_FG_TYPE, 0x0000_0001),
                (P_NODES, 0x0002_0007),
                (P_PCM, 0x001E_07F0),
                (P_OUT_AMP, 0x8000_0000),
            ],
            &[],
            0,
        ),
    );
    for cvt in 2..=4u8 {
        nodes.insert(
            cvt,
            node(&[(P_WIDGET_CAPS, DIG_CVT), (P_PCM, 0x000E_0070)], &[], 0),
        );
    }
    for pin in 5..=7u8 {
        let mut n = node(
            &[
                (P_WIDGET_CAPS, DIG_PIN),
                (P_PIN_CAPS, 0x0100_0094),
                (P_CONN_LEN, 3),
            ],
            &[0x02, 0x03, 0x04],
            0x1856_0010 + u32::from(pin - 5) * 0x10,
        );
        n.dip_size = 32;
        nodes.insert(pin, n);
    }
    nodes.insert(8, node(&[(P_WIDGET_CAPS, VENDOR)], &[], 0));
    ModelCodec { nodes }
}

/// A TV's ELD: version 2, HDMI (or DP), named `name`, one SAD.
pub fn eld(name: &str, dp: bool) -> Vec<u8> {
    let mnl = name.len() as u8;
    let baseline = 16 + mnl as usize + 3;
    let mut e = vec![0x10, 0x00, baseline.div_ceil(4) as u8, 0x00];
    e.push((3 << 5) | mnl);
    e.push((1 << 4) | if dp { 1 << 2 } else { 0 });
    e.push(0);
    e.push(0x01); // front left/right
    e.extend_from_slice(&[0; 8]); // port ID
    e.extend_from_slice(&[0x1E, 0x6D, 0x01, 0x00]); // manufacturer, product
    e.extend_from_slice(name.as_bytes());
    e.extend_from_slice(&[0x09, 0x07, 0x07]); // LPCM, 2 ch, 32/44.1/48 kHz
    while e.len() % 4 != 0 {
        e.push(0);
    }
    e
}

/// Plug a monitor into pin `pin` of the codec at `codec`.
pub fn plug(m: &mut Model, codec: u8, pin: u8, name: &str, dp: bool) {
    let n = m.node(codec, pin);
    n.sense = crate::SENSE_PRESENT | crate::SENSE_ELD_VALID;
    n.eld = eld(name, dp);
}

/// The M70q's link: the ALC256 at address 0 and, when `display`, the
/// Intel display codec at address 2.
pub fn m70q(display: bool) -> (Model, u16) {
    let mut m = Model::default();
    m.codecs.insert(0, alc256());
    let mut statests = 1;
    if display {
        m.codecs.insert(2, intel_display());
        statests |= 1 << 2;
    }
    (m, statests)
}
