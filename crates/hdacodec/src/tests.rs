//! Host tests: the walk, the paths, Pin Sense/ELD, the choice and the
//! digital set-up against the model of the M70q's link (src/model.rs).
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::model::{self, m70q, plug};
use crate::verb::*;
use crate::*;

fn names(c: &Codec) -> Vec<(u8, u8, Jack)> {
    c.outputs.iter().map(|o| (o.pin, o.dac, o.jack)).collect()
}

#[test]
fn statests_walks_every_codec() {
    assert_eq!(present(0b0000_0101), vec![0, 2]);
    assert_eq!(present(0x8000), Vec::<u8>::new(), "bit 15 is reserved");
    let (mut m, statests) = m70q(true);
    let codecs = walk(&mut m, statests);
    assert_eq!(codecs.len(), 2);
    assert_eq!((codecs[0].addr, codecs[0].vendor), (0, 0x10EC_0256));
    assert_eq!((codecs[1].addr, codecs[1].vendor), (2, 0x8086_2815));
    assert_eq!(codecs[0].widgets.len(), 0x20);
    assert_eq!(codecs[1].widgets.len(), 7);
    // A codec STATESTS names that does not answer is left out.
    let (mut m, _) = m70q(true);
    assert_eq!(walk(&mut m, 0b0000_0111).len(), 2);
}

#[test]
fn alc256_analog_paths() {
    let (mut m, statests) = m70q(false);
    let codecs = walk(&mut m, statests);
    let c = &codecs[0];
    // Speaker 14h through mixer 0Ch to DAC 02h; headphones 21h through
    // mixer 0Dh to DAC 03h. Unused pins (1Ah, 1Bh) and the S/PDIF pin
    // (1Eh: digital, not HDMI/DP) are not outputs.
    assert_eq!(
        names(c),
        vec![(0x14, 0x02, Jack::Speaker), (0x21, 0x03, Jack::Headphones)]
    );
    assert_eq!(c.outputs[0].path, vec![(0x14, 0), (0x0C, 0), (0x02, 0)]);
    assert!(!c.display() && c.analog());
    // 44.1 and 48 kHz among the 16-bit rates.
    assert!(offers(c.outputs[0].rates, 48000) && offers(c.outputs[0].rates, 44100));
}

#[test]
fn intel_display_codec_pins_take_their_own_converters() {
    let (mut m, statests) = m70q(true);
    let codecs = walk(&mut m, statests);
    let d = &codecs[1];
    assert!(d.display() && !d.analog());
    assert_eq!(
        names(d),
        vec![
            (0x05, 0x02, Jack::Digital),
            (0x06, 0x03, Jack::Digital),
            (0x07, 0x04, Jack::Digital)
        ]
    );
    assert!(d
        .outputs
        .iter()
        .all(|o| o.presence == Presence::Absent && o.monitor.is_none()));
    assert_eq!(d.output_name(&d.outputs[0]), "HDMI/DP");
}

#[test]
fn monitor_present_and_eld() {
    let (mut m, statests) = m70q(true);
    plug(&mut m, 2, 0x06, "LG TV", false);
    let codecs = walk(&mut m, statests);
    let o = &codecs[1].outputs[1];
    assert_eq!(o.presence, Presence::Present);
    assert_eq!(
        o.monitor,
        Some(Monitor {
            name: String::from("LG TV"),
            dp: false,
            sads: 1
        })
    );
    assert_eq!(codecs[1].output_name(o), "HDMI \"LG TV\"");
    assert!(codecs[1]
        .summary()
        .contains("HDMI \"LG TV\" (pin 0x06 <- 0x03, monitor present)"));
    // Over DisplayPort, the ELD says so.
    let (mut m, statests) = m70q(true);
    plug(&mut m, 2, 0x05, "DELL U2720Q", true);
    let codecs = walk(&mut m, statests);
    assert_eq!(
        codecs[1].output_name(&codecs[1].outputs[0]),
        "DP \"DELL U2720Q\""
    );
    // Present but the ELD not (yet) valid: present, no monitor details.
    let (mut m, statests) = m70q(true);
    m.node(2, 0x07).sense = SENSE_PRESENT;
    let codecs = walk(&mut m, statests);
    assert_eq!(codecs[1].outputs[2].presence, Presence::Present);
    assert_eq!(codecs[1].outputs[2].monitor, None);
}

#[test]
fn auto_chooses_hdmi_when_a_monitor_is_present() {
    let (mut m, statests) = m70q(true);
    plug(&mut m, 2, 0x06, "LG TV", false);
    let codecs = walk(&mut m, statests);
    let p = choose(Sound::Auto, &codecs).unwrap();
    assert!(p.digital);
    assert_eq!(p.picks, vec![(1, 1)]);
    assert_eq!(p.rate, 48000);
    assert!(
        p.why
            .contains("a monitor is present on codec 2 pin 0x06 HDMI \"LG TV\""),
        "{}",
        p.why
    );
    assert_eq!(display_note(&codecs, 0x8086), None);
    // HDMI chooses the same.
    assert_eq!(choose(Sound::Hdmi, &codecs).unwrap().picks, vec![(1, 1)]);
    // ANALOG keeps the speaker and headphones.
    let a = choose(Sound::Analog, &codecs).unwrap();
    assert!(!a.digital);
    assert_eq!(a.picks, vec![(0, 0), (0, 1)]);
    assert_eq!(a.why, "analog, as asked");
}

#[test]
fn auto_chooses_analog_without_a_monitor() {
    let (mut m, statests) = m70q(true);
    let codecs = walk(&mut m, statests);
    let p = choose(Sound::Auto, &codecs).unwrap();
    assert!(!p.digital);
    assert_eq!(p.picks, vec![(0, 0), (0, 1)]);
    assert_eq!(p.why, "analog (no monitor sensed on HDMI/DP)");
    assert_eq!(display_note(&codecs, 0x8086), Some(NO_MONITOR_SENSED));
    // HDMI asked: the display pins anyway.
    let h = choose(Sound::Hdmi, &codecs).unwrap();
    assert!(h.digital);
    assert_eq!(h.picks, vec![(1, 0), (1, 1), (1, 2)]);
    assert!(
        h.why
            .starts_with("HDMI/DP as asked, though no monitor is sensed"),
        "{}",
        h.why
    );
}

#[test]
fn no_display_codec_is_said_plainly() {
    // The firmware left display audio off: only the ALC256 on the link.
    let (mut m, statests) = m70q(false);
    let codecs = walk(&mut m, statests);
    assert_eq!(
        display_note(&codecs, 0x8086),
        Some("no display codec (display audio not enabled by the firmware, or none on this machine): HDMI sound unavailable")
    );
    assert_eq!(
        display_note(&codecs, 0x1022),
        Some("no HDMI/DP output on this controller")
    );
    let auto = choose(Sound::Auto, &codecs).unwrap();
    assert_eq!(
        (auto.digital, auto.why.as_str()),
        (false, "analog (no HDMI/DP output)")
    );
    let hdmi = choose(Sound::Hdmi, &codecs).unwrap();
    assert!(!hdmi.digital);
    assert_eq!(hdmi.picks, vec![(0, 0), (0, 1)]);
    assert_eq!(
        hdmi.why,
        "analog instead: there is no HDMI/DP output (no display codec)"
    );
}

#[test]
fn display_codec_alone() {
    // A graphics card's HD Audio function: the display codec alone.
    let mut m = model::Model::default();
    m.codecs.insert(0, model::intel_display());
    let codecs = walk(&mut m, 1);
    let a = choose(Sound::Analog, &codecs).unwrap();
    assert!(a.digital);
    assert!(
        a.why
            .starts_with("HDMI/DP (there is no analog output; no monitor sensed)"),
        "{}",
        a.why
    );
    assert!(choose(Sound::Auto, &codecs).unwrap().digital);
    // Nothing at all: no plan.
    assert_eq!(choose(Sound::Auto, &[]), None);
}

#[test]
fn a_monitor_plugged_later_is_sensed_again() {
    let (mut m, statests) = m70q(true);
    let mut codecs = walk(&mut m, statests);
    assert!(!choose(Sound::Auto, &codecs).unwrap().digital);
    plug(&mut m, 2, 0x07, "TV", false);
    for c in codecs.iter_mut() {
        sense(&mut m, c);
    }
    let p = choose(Sound::Auto, &codecs).unwrap();
    assert!(p.digital);
    assert_eq!(p.picks, vec![(1, 2)]);
}

#[test]
fn sound_setting_from_config_sys() {
    assert_eq!(
        sound_setting("FILES=40\r\nBUFFERS=128\r\n"),
        (Sound::Auto, None)
    );
    assert_eq!(sound_setting("sound=hdmi\r\n"), (Sound::Hdmi, None));
    assert_eq!(sound_setting("SOUND = ANALOG\r\n"), (Sound::Analog, None));
    assert_eq!(
        sound_setting("SOUND=HDMI\r\nSOUND=AUTO\r\n"),
        (Sound::Auto, None)
    );
    assert_eq!(
        sound_setting("REM SOUND=HDMI\r\n; SOUND=ANALOG\r\n"),
        (Sound::Auto, None)
    );
    assert_eq!(
        sound_setting("SOUND=LOUD\r\n"),
        (Sound::Auto, Some(String::from("LOUD")))
    );
    assert_eq!(sound_setting("SOUNDS=HDMI\r\n"), (Sound::Auto, None));
}

#[test]
fn eld_parsing() {
    let e = model::eld("SAMSUNG", false);
    assert_eq!(
        parse_eld(&e),
        Some(Monitor {
            name: String::from("SAMSUNG"),
            dp: false,
            sads: 1
        })
    );
    assert_eq!(parse_eld(&e[..10]), None, "too short");
    let mut bad = e.clone();
    bad[0] = 0x08; // version 1
    assert_eq!(parse_eld(&bad), None);
}

#[test]
fn audio_infoframe() {
    let f = infoframe(false, 2);
    assert_eq!(f.len(), 14);
    assert_eq!(&f[..3], &[0x84, 0x01, 0x0A]);
    assert_eq!(f[4], 0x01, "two channels: CC = 1");
    assert_eq!(f.iter().fold(0u8, |s, &b| s.wrapping_add(b)), 0, "checksum");
    let d = infoframe(true, 2);
    assert_eq!(&d[..4], &[0x00, 0x84, 0x1B, 0x44]);
    assert_eq!(d[4], 0x01);
}

#[test]
fn digital_output_set_up() {
    let (mut m, statests) = m70q(true);
    plug(&mut m, 2, 0x06, "LG TV", false);
    let codecs = walk(&mut m, statests);
    m.sets.clear();
    let p = choose(Sound::Auto, &codecs).unwrap();
    let (ci, oi) = p.picks[0];
    let (c, o) = (&codecs[ci], &codecs[ci].outputs[oi]);
    prepare(&mut m, c, o);
    // The pin takes converter 03h (its connection 1), is enabled as an
    // output and unmuted; the converter is powered, DigEn set, 2 channels.
    assert_eq!(m.sent(2, 0x06, SET_CONN_SELECT), vec![1]);
    assert_eq!(m.sent(2, 0x06, SET_PIN_CONTROL), vec![0x40]);
    assert_eq!(m.sent(2, 0x06, SET_AMP), vec![0xB000]);
    assert_eq!(m.sent(2, 0x03, SET_POWER_STATE), vec![0]);
    assert_eq!(m.sent(2, 0x03, SET_DIGITAL_1), vec![0x01]);
    assert_eq!(m.sent(2, 0x03, SET_CHANNEL_COUNT), vec![1]);
    // The infoframe: transmission off, index 0, the 14 bytes, best effort.
    assert_eq!(m.sent(2, 0x06, SET_DIP_XMIT), vec![0x00, 0xC0]);
    assert_eq!(m.sent(2, 0x06, SET_DIP_INDEX), vec![0x00]);
    let data: Vec<u8> = m
        .sent(2, 0x06, SET_DIP_DATA)
        .into_iter()
        .map(|b| b as u8)
        .collect();
    assert_eq!(data, infoframe(false, 2));
    // Nothing touched the ALC256 or the other pins.
    assert!(m
        .sets
        .iter()
        .all(|s| s.0 == 2 && matches!(s.1, 0x03 | 0x06)));
    // Routed: the converter's format and stream tag; stopped: tag 0.
    route(&mut m, c.addr, o, format_for(p.rate).unwrap(), 1);
    assert_eq!(m.sent(2, 0x03, SET_FORMAT), vec![0x0011]);
    assert_eq!(m.sent(2, 0x03, SET_STREAM), vec![0x10]);
    route(&mut m, c.addr, o, 0, 0);
    assert_eq!(m.sent(2, 0x03, SET_STREAM), vec![0x10, 0x00]);
}

#[test]
fn analog_output_set_up() {
    let (mut m, statests) = m70q(true);
    let codecs = walk(&mut m, statests);
    m.sets.clear();
    let p = choose(Sound::Analog, &codecs).unwrap();
    for &(ci, oi) in &p.picks {
        prepare(&mut m, &codecs[ci], &codecs[ci].outputs[oi]);
    }
    // Speaker: enabled, EAPD; headphones: HP drive; the mixers' inputs
    // from the DACs unmuted; no digital verbs; the display codec untouched.
    assert_eq!(m.sent(0, 0x14, SET_PIN_CONTROL), vec![0x40]);
    assert_eq!(m.sent(0, 0x14, SET_EAPD), vec![0x02]);
    assert_eq!(m.sent(0, 0x21, SET_PIN_CONTROL), vec![0xC0]);
    assert_eq!(m.sent(0, 0x0C, SET_AMP), vec![0x7000]);
    assert_eq!(m.sent(0, 0x0D, SET_AMP), vec![0x7000]);
    assert!(m
        .sets
        .iter()
        .all(|s| s.0 == 0 && s.2 != SET_DIGITAL_1 && s.2 != SET_DIP_DATA));
}

#[test]
fn rates_shared_or_the_first_alone() {
    assert_eq!(mix_rate(1 << 6), 48000);
    assert_eq!(mix_rate(1 << 5), 44100);
    assert_eq!(mix_rate((1 << 8) | (1 << 2)), 96000);
    assert_eq!(mix_rate(0), 0);
    assert_eq!(format_for(48000), Some(0x0011));
    assert_eq!(format_for(44100), Some(0x4011));
}
