//! HDA.EXE — a user-mode driver (D-127) for Intel High Definition Audio
//! controllers: the kernel's built-in HD Audio driver moved out of the
//! kernel (DIRECTION.md Stage 16, part 2 of the drivers task; FREEHOLD
//! D-238). The controller, its command rings, the codec walk and the
//! output stream are here; the kernel keeps the sound family — every
//! program's stream, rate conversion, mixing, the volume and the boot
//! chime — and lends this driver the ring it mixes into while something
//! plays (the sound bridge, `DRIVER_SOUND`).
//!
//! As the built-in did (D-085, D-103): the controller is stopped, reset and
//! given its command and response rings (CORB and RIRB, up to 256 entries),
//! with the immediate command registers as the fallback; every response is
//! acknowledged. Since 1.2.0 (FREEHOLD D-404, hardware goal item 6) it walks
//! every codec STATESTS reports — on a PC the analog codec (e.g. a Realtek
//! ALC256) and the display codec (Intel's, for HDMI/DP) share the link —
//! and every widget of each one's audio function group (`crates/hdacodec`,
//! host-tested): analog line-out, speaker and headphone pins followed
//! through selectors and mixers to an analog converter; HDMI/DisplayPort
//! pins to a digital converter each, with Pin Sense (monitor present) and
//! the ELD (its name, HDMI or DP). `CONFIG.SYS`'s `SOUND=AUTO|HDMI|ANALOG`
//! (read from C:\CONFIG.SYS here; AUTO without a line) chooses: AUTO plays
//! on HDMI/DP when a monitor is present on a display pin, else analog;
//! HDMI on the display pins whenever there are some (analog without);
//! ANALOG on the analog outputs. Without a display codec the boot log says
//! so plainly. The chosen paths are set up: connections selected,
//! amplifiers unmuted at 0 dB, pins enabled (headphone drive, EAPD),
//! widgets powered; a digital converter gets DigEn and a channel count of
//! two, its pin the audio infoframe. One output stream (tag 1) feeds every
//! chosen converter: 16-bit stereo at 48 kHz when they all offer it, else
//! 44.1 kHz, else the highest rate they share. Before each stream the
//! display pins are sensed again, so a TV switched on after boot is taken.
//!
//! Idle, it holds one page of DMA memory — CORB (1 KiB), RIRB (2 KiB) and
//! the stream's buffer descriptor list (at 3 KiB) — and sleeps in the
//! kernel until a program opens a stream. Playing, it tells the mixer the
//! link position as each piece of the ring has been played: the ring is
//! cut into pieces of about 20 ms, each buffer descriptor asks for an
//! interrupt on completion, and the driver sleeps in `DRIVER_WAIT` until
//! its controller's MSI comes (FREEHOLD D-242; 1.1.0) — about fifty
//! wake-ups a second while something plays, none while nothing does.
//! A controller without MSI (or a kernel without `DRIVER_IRQ`) is polled
//! every 2 ms as 1.0.0 was. Only the output stream's interrupt is
//! enabled; the command rings stay polled. When the last stream ends it
//! stops the stream and the kernel takes the ring back. It needs no
//! `unsafe`: every register access and every byte of DMA goes through the
//! checked wrappers in `freehold_rt::driver`.
#![no_std]
#![no_main]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use freehold_rt::driver::{self, Bar0, Dma, SoundRing};
use freehold_rt::{println, thread, Psp};
use hdacodec::{format_for, Codec, Link, Output, Plan, Sound};

freehold_rt::program!(main);

// Controller registers.
const GCAP: u32 = 0x00;
const GCTL: u32 = 0x08;
const STATESTS: u32 = 0x0E;
const INTCTL: u32 = 0x20;
const CORBLBASE: u32 = 0x40;
const CORBUBASE: u32 = 0x44;
const CORBWP: u32 = 0x48;
const CORBRP: u32 = 0x4A;
const CORBCTL: u32 = 0x4C;
const CORBSIZE: u32 = 0x4E;
const RIRBLBASE: u32 = 0x50;
const RIRBUBASE: u32 = 0x54;
const RIRBWP: u32 = 0x58;
const RINTCNT: u32 = 0x5A;
const RIRBCTL: u32 = 0x5C;
const RIRBSTS: u32 = 0x5D;
const RIRBSIZE: u32 = 0x5E;
const ICOI: u32 = 0x60;
const IRII: u32 = 0x64;
const ICS: u32 = 0x68;
const SD_BASE: u32 = 0x80;
const SD_SIZE: u32 = 0x20;
// Stream descriptor registers, from the descriptor's base.
const SD_CTL: u32 = 0x00;
const SD_STS: u32 = 0x03;
const SD_CTL_STREAM: u32 = 0x02;
const SD_LPIB: u32 = 0x04;
const SD_CBL: u32 = 0x08;
const SD_LVI: u32 = 0x0C;
const SD_FIFOS: u32 = 0x10;
const SD_FMT: u32 = 0x12;
const SD_BDPL: u32 = 0x18;
const SD_BDPU: u32 = 0x1C;

/// The stream tag the output stream and its converters share.
const STREAM_TAG: u8 = 1;
/// Where the rings and the descriptor list sit in the driver's one page.
const RIRB_OFFSET: usize = 1024;
const BDL_OFFSET: usize = 3072;
/// The ring the kernel lends is played in pieces of about this long (ms),
/// a buffer descriptor each, between 4 and `BDL_MAX` of them.
const PIECE_MS: u32 = 20;
const BDL_MAX: usize = 64;
/// How often a playing stream's position is given to the mixer when the
/// controller has no interrupt (ms).
const POLL_MS: u64 = 2;
/// With an interrupt, the longest sleep between two looks at the position
/// (ms): should an interrupt not come, the mixer (150 ms ahead) still runs.
const IRQ_WAIT_MS: u64 = 100;
/// INTCTL: global interrupt enable; a stream's enable is bit (its index).
const GIE: u32 = 1 << 31;
/// A stream's control: run, interrupt on completion; its status: buffer
/// completion, FIFO error, descriptor error (each cleared by writing 1).
const SD_RUN: u8 = 0x02;
const SD_IOCE: u8 = 0x04;
const SD_STS_ALL: u8 = 0x1C;
/// How long one wait for something to play lasts before it is asked again.
const WAIT_MS: u64 = 1000;

struct Hda {
    regs: Bar0,
    /// CORB, RIRB and the buffer descriptor list.
    page: Dma,
    corb_entries: u16,
    rirb_entries: u16,
    rirb_read: u16,
    immediate: bool,
    /// Every codec on the link (STATESTS), read.
    codecs: Vec<Codec>,
    /// CONFIG.SYS's SOUND= and what it chose: the outputs fed (codec
    /// index, output index).
    sound: Sound,
    plan: Plan,
    /// The first output stream descriptor's registers, and its index
    /// (input streams come first).
    sd: u32,
    sd_index: u32,
    mix_rate: u32,
    /// The controller interrupts on each piece played (its MSI).
    irq: bool,
}

fn now_ns() -> u64 {
    thread::monotonic_ns()
}

fn delay_us(us: u64) {
    let until = now_ns() + us * 1000;
    while now_ns() < until {
        core::hint::spin_loop();
    }
}

/// Wait up to `ms` for `done`; true if it came.
fn wait_for(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let until = now_ns() + ms * 1_000_000;
    loop {
        if done() {
            return true;
        }
        if now_ns() >= until {
            return false;
        }
        core::hint::spin_loop();
    }
}

impl Hda {
    /// Send one verb to the codec at `codec` and return its answer.
    fn command(&mut self, codec: u8, nid: u8, verb: u32) -> Option<u32> {
        let word = (u32::from(codec) << 28) | (u32::from(nid) << 20) | (verb & 0xF_FFFF);
        if self.immediate {
            return self.command_immediate(word);
        }
        self.regs.write8(RIRBSTS, 0x05);
        let wp = (self.regs.read16(CORBWP) & 0xFF).wrapping_add(1) % self.corb_entries;
        self.page.write_u32(usize::from(wp) * 4, word);
        self.regs.write16(CORBWP, wp);
        loop {
            let index = self.rirb_read;
            let regs = &self.regs;
            if !wait_for(20, || regs.read16(RIRBWP) & 0xFF != index) {
                return None;
            }
            let index = (index + 1) % self.rirb_entries;
            self.rirb_read = index;
            let at = RIRB_OFFSET + usize::from(index) * 8;
            let response = self.page.read_u32(at);
            let extra = self.page.read_u32(at + 4);
            // Acknowledge the answer: a controller stops taking commands
            // once its response count is reached until this is cleared.
            self.regs.write8(RIRBSTS, 0x05);
            if extra & 0x10 != 0 {
                continue; // unsolicited: not our answer
            }
            return Some(response);
        }
    }

    fn command_immediate(&mut self, word: u32) -> Option<u32> {
        let regs = &self.regs;
        if !wait_for(20, || regs.read16(ICS) & 1 == 0) {
            return None;
        }
        regs.write16(ICS, 0x2); // clear "result valid"
        regs.write32(ICOI, word);
        regs.write16(ICS, 0x1);
        if !wait_for(20, || regs.read16(ICS) & 0x3 == 0x2) {
            return None;
        }
        Some(regs.read32(IRII))
    }

    /// The outputs the plan feeds, as (codec address, output).
    fn fed(&self) -> Vec<(u8, Output)> {
        self.plan
            .picks
            .iter()
            .map(|&(ci, oi)| (self.codecs[ci].addr, self.codecs[ci].outputs[oi].clone()))
            .collect()
    }

    /// Set up the paths of the plan's outputs.
    fn prepare_plan(&mut self) {
        for &(ci, oi) in &self.plan.picks.clone() {
            let codec = self.codecs[ci].clone();
            hdacodec::prepare(self, &codec, &codec.outputs[oi]);
        }
    }

    /// Before a stream starts: sense the pins again and choose again, so
    /// a monitor plugged in (or a TV switched on) since is taken, or one
    /// gone is left, when its converters can play at the mixing rate.
    fn choose_again(&mut self) {
        let mut codecs = core::mem::take(&mut self.codecs);
        for c in codecs.iter_mut().filter(|c| c.display()) {
            hdacodec::sense(self, c);
        }
        self.codecs = codecs;
        let Some(plan) = hdacodec::choose(self.sound, &self.codecs) else {
            return;
        };
        if plan.picks == self.plan.picks {
            return;
        }
        let rates = plan
            .picks
            .iter()
            .fold(0x1FF, |m, &(ci, oi)| m & self.codecs[ci].outputs[oi].rates);
        if !hdacodec::offers(rates, self.mix_rate) {
            return;
        }
        println!("HDA: SOUND={}: now {}", self.sound.name(), plan.why);
        self.plan = plan;
        self.prepare_plan();
    }
}

impl Link for Hda {
    fn verb(&mut self, codec: u8, nid: u8, verb: u32) -> Option<u32> {
        self.command(codec, nid, verb)
    }

    fn wait_us(&mut self, us: u32) {
        delay_us(u64::from(us));
    }
}

/// How many buffer descriptors the ring is played in: pieces of about
/// `PIECE_MS` at `rate` (16-bit stereo), a power of two from 4 to
/// `BDL_MAX`, so each is a whole number of 128-byte lines.
fn bdl_entries(rate: u32, ring: usize) -> usize {
    let piece = (rate as usize * 4 * PIECE_MS as usize / 1000).max(128);
    let mut entries = 4;
    while entries < BDL_MAX && ring / (entries * 2) >= piece {
        entries *= 2;
    }
    entries
}

/// Choose the largest ring the controller offers (256, 16 or 2 entries).
fn pick_ring_size(regs: &Bar0, reg: u32) -> u16 {
    let size = regs.read8(reg);
    let (select, entries) = if size & 0x40 != 0 {
        (2, 256)
    } else if size & 0x20 != 0 {
        (1, 16)
    } else {
        (0, 2)
    };
    regs.write8(reg, (size & !0x3) | select);
    entries
}

/// Reset the controller, give it its rings and find a codec with an
/// output. `Err` says why not.
fn start(name: &str, vendor: u16, sound: Sound, bad_value: Option<String>) -> Result<Hda, String> {
    let regs = Bar0::map(0).ok_or_else(|| format!("{name}: cannot map its registers (BAR 0)"))?;
    let page = Dma::alloc(4096).ok_or_else(|| format!("{name}: no DMA memory"))?;
    let gcap = regs.read16(GCAP);
    let iss = u32::from((gcap >> 8) & 0xF);
    let oss = u32::from((gcap >> 12) & 0xF);
    let bss = u32::from((gcap >> 3) & 0x1F);
    if oss == 0 {
        return Err(format!("{name} has no output streams"));
    }
    // Stop whatever the firmware left running, then reset the controller.
    regs.write8(CORBCTL, 0);
    regs.write8(RIRBCTL, 0);
    for s in 0..iss + oss + bss {
        let at = SD_BASE + s * SD_SIZE;
        regs.write8(at + SD_CTL, regs.read8(at + SD_CTL) & !0x02);
    }
    regs.write32(INTCTL, 0);
    regs.write32(GCTL, regs.read32(GCTL) & !1);
    if !wait_for(100, || regs.read32(GCTL) & 1 == 0) {
        return Err(format!("{name} did not enter reset"));
    }
    delay_us(200);
    regs.write32(GCTL, regs.read32(GCTL) | 1);
    if !wait_for(100, || regs.read32(GCTL) & 1 == 1) {
        return Err(format!("{name} did not leave reset"));
    }
    // Codecs announce themselves within 521 us of the reset ending: wait
    // for the first, then 1 ms for any others.
    wait_for(2, || regs.read16(STATESTS) & 0x7FFF != 0);
    delay_us(1000);
    let present = regs.read16(STATESTS);
    regs.write16(STATESTS, present);

    // The command ring (CORB, 1 KiB at 0) and the answer ring (RIRB,
    // 2 KiB at 1 KiB), in the one page.
    let corb_entries = pick_ring_size(&regs, CORBSIZE);
    let rirb_entries = pick_ring_size(&regs, RIRBSIZE);
    let phys = page.phys();
    let rirb = phys + RIRB_OFFSET as u64;
    regs.write32(CORBLBASE, phys as u32);
    regs.write32(CORBUBASE, (phys >> 32) as u32);
    regs.write16(CORBWP, 0);
    regs.write16(CORBRP, 0x8000);
    wait_for(1, || regs.read16(CORBRP) & 0x8000 != 0);
    regs.write16(CORBRP, 0);
    wait_for(1, || regs.read16(CORBRP) & 0x8000 == 0);
    regs.write32(RIRBLBASE, rirb as u32);
    regs.write32(RIRBUBASE, (rirb >> 32) as u32);
    regs.write16(RIRBWP, 0x8000);
    regs.write16(RINTCNT, 1);
    regs.write8(CORBCTL, 0x02);
    // DMA on, and the response "interrupt" flag on (INTCTL stays 0, so no
    // interrupt is raised): some controllers, QEMU's among them, take no
    // more commands after RINTCNT answers until that flag is cleared.
    regs.write8(RIRBCTL, 0x03);

    let mut hda = Hda {
        regs,
        page,
        corb_entries,
        rirb_entries,
        rirb_read: 0,
        immediate: false,
        codecs: Vec::new(),
        sound,
        plan: Plan {
            digital: false,
            picks: Vec::new(),
            rate: 0,
            why: String::new(),
        },
        sd: SD_BASE + iss * SD_SIZE,
        sd_index: iss,
        mix_rate: 0,
        irq: false,
    };
    // Every codec on the link, not just the first: on a PC the analog
    // codec and the display codec (HDMI/DP) share it.
    for addr in hdacodec::present(present) {
        if hda.command(addr, 0, 0xF0000).is_none() && !hda.immediate {
            // No answer through the rings: try the immediate interface.
            hda.immediate = true;
        }
        match hdacodec::read_codec(&mut hda, addr) {
            Some(codec) => {
                println!("HDA: {}", codec.summary());
                hda.codecs.push(codec);
            }
            None => println!("HDA: codec {addr}: no audio function group"),
        }
    }
    if let Some(note) = hdacodec::display_note(&hda.codecs, vendor) {
        println!("HDA: {note}");
    }
    if let Some(value) = bad_value {
        println!("HDA: SOUND={value} is not AUTO, HDMI or ANALOG; AUTO used");
    }
    let Some(plan) = hdacodec::choose(sound, &hda.codecs) else {
        hda.regs.write8(CORBCTL, 0);
        hda.regs.write8(RIRBCTL, 0);
        return Err(format!("{name}: no codec with an output"));
    };
    println!("HDA: SOUND={}: {}", sound.name(), plan.why);
    hda.mix_rate = plan.rate;
    hda.plan = plan;
    hda.prepare_plan();
    Ok(hda)
}

impl Hda {
    fn stop_stream(&self) {
        let ctl = self.sd + SD_CTL;
        self.regs
            .write8(ctl, self.regs.read8(ctl) & !(SD_RUN | SD_IOCE));
        let regs = &self.regs;
        wait_for(10, || regs.read8(ctl) & SD_RUN == 0);
        self.regs.write8(self.sd + SD_STS, SD_STS_ALL);
    }

    /// Take the controller's MSI (D-242) and enable the output stream's
    /// interrupt alone; false (polled) without one.
    fn take_interrupt(&mut self) -> bool {
        if driver::interrupts().is_none() {
            return false;
        }
        self.regs.write32(INTCTL, GIE | (1 << self.sd_index));
        self.irq = true;
        true
    }

    /// Start the output stream on the ring the mixer lent: its buffer
    /// descriptor list, the stream's registers, the converters' format and
    /// tag. The bytes the controller fetches ahead of its position.
    fn start_stream(&mut self, ring: SoundRing) -> u32 {
        let format = format_for(self.mix_rate).unwrap_or(0);
        let entries = bdl_entries(self.mix_rate, ring.len);
        let piece = (ring.len / entries) as u64;
        // Interrupt on completion of each piece, when there is one.
        let ioc = u32::from(self.irq);
        for i in 0..entries {
            let at = BDL_OFFSET + i * 16;
            let address = ring.phys + i as u64 * piece;
            self.page.write_u32(at, address as u32);
            self.page.write_u32(at + 4, (address >> 32) as u32);
            self.page.write_u32(at + 8, piece as u32);
            self.page.write_u32(at + 12, ioc);
        }
        self.stop_stream();
        let ctl = self.sd + SD_CTL;
        let regs = &self.regs;
        regs.write8(ctl, 0x01);
        wait_for(10, || regs.read8(ctl) & 0x01 != 0);
        regs.write8(ctl, 0x00);
        wait_for(10, || regs.read8(ctl) & 0x01 == 0);
        let bdl = self.page.phys() + BDL_OFFSET as u64;
        regs.write32(self.sd + SD_CBL, ring.len as u32);
        regs.write16(self.sd + SD_LVI, (entries - 1) as u16);
        regs.write16(self.sd + SD_FMT, format);
        regs.write32(self.sd + SD_BDPL, bdl as u32);
        regs.write32(self.sd + SD_BDPU, (bdl >> 32) as u32);
        regs.write8(self.sd + SD_CTL_STREAM, STREAM_TAG << 4);
        for (codec, out) in self.fed() {
            hdacodec::route(self, codec, &out, format, STREAM_TAG);
        }
        let fifos = u32::from(self.regs.read16(self.sd + SD_FIFOS));
        self.regs.write8(self.sd + SD_STS, SD_STS_ALL);
        self.regs
            .write8(ctl, if self.irq { SD_RUN | SD_IOCE } else { SD_RUN });
        (fifos + 64).next_multiple_of(4).max(256)
    }

    /// The last stream ended: stop the controller's stream and let go of
    /// the ring.
    fn stop(&mut self) {
        self.stop_stream();
        for (codec, out) in self.fed() {
            hdacodec::route(self, codec, &out, 0, 0);
        }
        self.regs.write32(self.sd + SD_BDPL, 0);
        self.regs.write32(self.sd + SD_BDPU, 0);
    }

    /// Play the ring until the mixer says stop.
    fn play(&mut self, ring: SoundRing) {
        self.choose_again();
        let fetched = self.start_stream(ring);
        let len = ring.len as u32;
        loop {
            if self.irq {
                // Until a piece has been played (or, should its interrupt
                // not come, a while); then acknowledge it before looking
                // at the position, so the next piece interrupts again.
                driver::wait(IRQ_WAIT_MS);
                self.regs.write8(self.sd + SD_STS, SD_STS_ALL);
            } else {
                thread::sleep_ms(POLL_MS);
            }
            let position = self.regs.read32(self.sd + SD_LPIB) % len.max(1);
            if !driver::sound_played(position, fetched) {
                break;
            }
        }
        self.stop();
        driver::sound_stopped();
    }
}

fn main(_psp: &Psp) -> u8 {
    let Some(dev) = driver::device() else {
        println!("HDA: run by the driver system, not by hand.");
        return 1;
    };
    let name = format!("HD Audio {:04x}:{:04x}", dev.vendor, dev.device);
    if dev.class != 0x04 || dev.subclass != 0x03 {
        // A catalog line names a vendor's multimedia devices; this one is
        // not an HD Audio controller.
        let why = format!(
            "{:04x}:{:04x} is not an HD Audio controller (class {:02x}{:02x})",
            dev.vendor, dev.device, dev.class, dev.subclass
        );
        driver::status(&why);
        println!("HDA: {}", why);
        return 2;
    }
    driver::enable();
    // CONFIG.SYS's SOUND= (the kernel leaves the line to this driver, as
    // DRIVERS= is DRIVERS.EXE's).
    let config = freehold_rt::fs::read_file("C:\\CONFIG.SYS").unwrap_or_default();
    let (sound, bad_value) = hdacodec::sound_setting(&String::from_utf8_lossy(&config));
    let mut h = match start(&name, dev.vendor, sound, bad_value) {
        Ok(h) => h,
        Err(why) => {
            driver::status(&why);
            println!("HDA: {}", why);
            return 1;
        }
    };
    let (first, _) = h.plan.picks[0];
    let codec = &h.codecs[first];
    let mut outputs: Vec<String> = h
        .plan
        .picks
        .iter()
        .map(|&(ci, oi)| {
            let c = &h.codecs[ci];
            let caps = c.widget(c.outputs[oi].pin).map_or(0, |w| w.pin_caps);
            String::from(c.outputs[oi].label(caps))
        })
        .collect();
    outputs.dedup();
    let mut dacs: Vec<(usize, u8)> = h
        .plan
        .picks
        .iter()
        .map(|&(ci, oi)| (ci, h.codecs[ci].outputs[oi].dac))
        .collect();
    dacs.sort_unstable();
    dacs.dedup();
    let converters = dacs.len();
    let description = format!(
        "{}, codec {}: {:04x}:{:04x}, {} through {} converter(s){}",
        name,
        codec.addr,
        codec.vendor >> 16,
        codec.vendor & 0xFFFF,
        outputs.join(", "),
        converters,
        if h.immediate {
            ", immediate commands"
        } else {
            ""
        }
    );
    if !driver::sound_register(h.mix_rate, &description) {
        h.stop();
        println!("HDA: another driver is the sound output.");
        return 1;
    }
    driver::status(if h.take_interrupt() {
        "interrupts (MSI)"
    } else {
        "polled"
    });
    loop {
        if let Some(ring) = driver::sound_wait(WAIT_MS) {
            h.play(ring);
        }
    }
}
