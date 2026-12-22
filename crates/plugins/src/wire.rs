use std::io::{BufRead, BufReader, Read, Write};

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Classes(String),
    Load { path: String, index: usize, rate: u32, block: usize },
    Process,
    ProcessWithSide,
    ProcessAt(i64),
    Region(Region),
    Called(String),
    OnTrack(String, i64),
    Touched,
    Show,
    Hide,
    Save,
    Knobs,
    Turn { knob: usize, value: f32 },
    Readings,
    FromText { knob: usize, text: String },
    Restore(Vec<u8>),
    Seat(usize),
    Unload(usize),
    Chain { side: bool, links: Vec<Link> },
    Timing(Song),
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Song {
    pub at: i64,
    pub tempo: f64,
    pub beats: u32,
    pub beat_unit: u32,
    pub playing: bool,
    pub recording: bool,
}

impl Default for Song {
    fn default() -> Self {
        Self { at: 0, tempo: 120.0, beats: 4, beat_unit: 4, playing: false, recording: false }
    }
}

impl Song {
    fn line(&self) -> String {
        format!("{}\t{}\t{}\t{}\t{}\t{}", self.at, self.tempo, self.beats, self.beat_unit, self.playing as u8, self.recording as u8)
    }

    fn from_parts<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Option<Self> {
        Some(Self {
            at: parts.next()?.parse().ok()?,
            tempo: parts.next()?.parse().ok()?,
            beats: parts.next()?.parse().ok()?,
            beat_unit: parts.next()?.parse().ok()?,
            playing: parts.next()? == "1",
            recording: parts.next()? == "1",
        })
    }

    pub fn same_shape(&self, other: &Self) -> bool {
        self.tempo == other.tempo && self.beats == other.beats && self.beat_unit == other.beat_unit && self.playing == other.playing && self.recording == other.recording
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub seat: usize,
    pub mix: f32,
}

impl Link {
    pub fn wet(seat: usize) -> Self {
        Self { seat, mix: 1.0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Classes(Vec<String>),
    Loaded { inputs: usize, outputs: usize, latency: usize, ara: bool },
    State(Vec<u8>),
    Knobs(Vec<String>),
    Readings(Vec<Reading>),
    Value(f32),
    Edited(bool),
    Fine,
    Fell(usize),
    SaveTheSong,
    UndoAnEdit,
    RedoAnEdit,
    KnobMoved,
    LatencyMoved { seat: usize, frames: usize },
    NoWindow(String),
    Trouble(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub name: String,
    pub value: f32,
    pub text: String,
}

fn links_text(links: &[Link]) -> String {
    links.iter().map(|link| format!("{}\x1e{}", link.seat, link.mix)).collect::<Vec<_>>().join("\x1f")
}

fn links_from(text: &str) -> Option<Vec<Link>> {
    let mut links = Vec::new();
    for entry in text.split('\x1f').filter(|entry| !entry.is_empty()) {
        let mut bits = entry.split('\x1e');
        links.push(Link { seat: bits.next()?.parse().ok()?, mix: bits.next()?.parse().ok()? });
    }
    Some(links)
}

fn tidy(text: &str) -> String {
    text.replace(['\t', '\n', '\x1e', '\x1f'], " ")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub file: String,
    pub name: String,
    pub start: f64,
    pub offset: f64,
    pub length: f64,
    pub stretch: f64,
    pub tempo: f64,
}

impl Region {
    fn line(&self) -> String {
        let tidy = |text: &str| text.replace(['\t', '\n'], " ");
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            tidy(&self.file),
            tidy(&self.name),
            self.start,
            self.offset,
            self.length,
            self.stretch,
            self.tempo
        )
    }

    fn from_parts<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Option<Self> {
        Some(Self {
            file: parts.next()?.to_string(),
            name: parts.next()?.to_string(),
            start: parts.next()?.parse().ok()?,
            offset: parts.next()?.parse().ok()?,
            length: parts.next()?.parse().ok()?,
            stretch: parts.next()?.parse().ok()?,
            tempo: parts.next()?.parse().ok()?,
        })
    }
}

impl Ask {
    pub fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        let line = match self {
            Ask::Classes(path) => format!("classes\t{path}"),
            Ask::Load { path, index, rate, block } => format!("load\t{path}\t{index}\t{rate}\t{block}"),
            Ask::Process => "process".to_string(),
            Ask::ProcessWithSide => "process2".to_string(),
            Ask::ProcessAt(at) => format!("processat\t{at}"),
            Ask::Region(region) => format!("region\t{}", region.line()),
            Ask::Called(called) => format!("called\t{}", tidy(called)),
            Ask::OnTrack(name, index) => format!("ontrack\t{index}\t{}", tidy(name)),
            Ask::Touched => "touched".to_string(),
            Ask::Show => "show".to_string(),
            Ask::Hide => "hide".to_string(),
            Ask::Save => "save".to_string(),
            Ask::Knobs => "knobs".to_string(),
            Ask::Turn { knob, value } => format!("turn\t{knob}\t{value}"),
            Ask::Readings => "readings".to_string(),
            Ask::FromText { knob, text } => format!("fromtext\t{knob}\t{}", tidy(text)),
            Ask::Restore(state) => format!("restore\t{}", hex_of(state)),
            Ask::Seat(seat) => format!("seat\t{seat}"),
            Ask::Unload(seat) => format!("unload\t{seat}"),
            Ask::Chain { side, links } => format!("chain\t{}\t{}", *side as u8, links_text(links)),
            Ask::Timing(song) => format!("timing\t{}", song.line()),
            Ask::Quit => "quit".to_string(),
        };
        writeln!(out, "{line}")?;
        out.flush()
    }

    pub fn read(line: &str) -> Option<Self> {
        let mut parts = line.trim_end().split('\t');
        match parts.next()? {
            "classes" => Some(Ask::Classes(parts.next()?.to_string())),
            "load" => Some(Ask::Load {
                path: parts.next()?.to_string(),
                index: parts.next()?.parse().ok()?,
                rate: parts.next()?.parse().ok()?,
                block: parts.next()?.parse().ok()?,
            }),
            "process" => Some(Ask::Process),
            "process2" => Some(Ask::ProcessWithSide),
            "processat" => Some(Ask::ProcessAt(parts.next()?.parse().ok()?)),
            "region" => Some(Ask::Region(Region::from_parts(&mut parts)?)),
            "called" => Some(Ask::Called(parts.next().unwrap_or("").to_string())),
            "touched" => Some(Ask::Touched),
            "ontrack" => {
                let index = parts.next()?.parse().ok()?;
                Some(Ask::OnTrack(parts.next().unwrap_or("").to_string(), index))
            }
            "show" => Some(Ask::Show),
            "hide" => Some(Ask::Hide),
            "save" => Some(Ask::Save),
            "knobs" => Some(Ask::Knobs),
            "turn" => Some(Ask::Turn { knob: parts.next()?.parse().ok()?, value: parts.next()?.parse().ok()? }),
            "readings" => Some(Ask::Readings),
            "fromtext" => Some(Ask::FromText { knob: parts.next()?.parse().ok()?, text: parts.next().unwrap_or("").to_string() }),
            "restore" => Some(Ask::Restore(bytes_of(parts.next().unwrap_or(""))?)),
            "seat" => Some(Ask::Seat(parts.next()?.parse().ok()?)),
            "unload" => Some(Ask::Unload(parts.next()?.parse().ok()?)),
            "chain" => Some(Ask::Chain { side: parts.next()? == "1", links: links_from(parts.next().unwrap_or(""))? }),
            "timing" => Some(Ask::Timing(Song::from_parts(&mut parts)?)),
            "quit" => Some(Ask::Quit),
            _ => None,
        }
    }
}

impl Reply {
    pub fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        let line = match self {
            Reply::Classes(names) => format!("classes\t{}", names.join("\x1f")),
            Reply::Loaded { inputs, outputs, latency, ara } => format!("loaded\t{inputs}\t{outputs}\t{latency}\t{}", *ara as u8),
            Reply::State(state) => format!("state\t{}", hex_of(state)),
            Reply::Knobs(names) => format!("knobs\t{}", names.join("\x1f")),
            Reply::Readings(found) => format!("readings\t{}", found.iter().map(|reading| format!("{}\x1e{}\x1e{}", tidy(&reading.name), reading.value, tidy(&reading.text))).collect::<Vec<_>>().join("\x1f")),
            Reply::Value(value) => format!("value\t{value}"),
            Reply::Edited(yes) => format!("edited\t{}", *yes as u8),
            Reply::Fine => "fine".to_string(),
            Reply::Fell(seat) => format!("{FELL}\t{seat}"),
            Reply::SaveTheSong => "savesong".to_string(),
            Reply::UndoAnEdit => "undoedit".to_string(),
            Reply::RedoAnEdit => "redoedit".to_string(),
            Reply::KnobMoved => "knobmoved".to_string(),
            Reply::LatencyMoved { seat, frames } => format!("{LATENCY_MOVED}\t{seat}\t{frames}"),
            Reply::NoWindow(why) => format!("{NO_WINDOW}\t{}", tidy(why)),
            Reply::Trouble(why) => format!("trouble\t{}", why.replace('\n', " ")),
        };
        writeln!(out, "{line}")?;
        out.flush()
    }

    pub fn read(line: &str) -> Option<Self> {
        let mut parts = line.trim_end().split('\t');
        match parts.next()? {
            "classes" => {
                let rest = parts.next().unwrap_or("");
                let names = if rest.is_empty() { Vec::new() } else { rest.split('\x1f').map(str::to_string).collect() };
                Some(Reply::Classes(names))
            }
            "loaded" => Some(Reply::Loaded {
                inputs: parts.next()?.parse().ok()?,
                outputs: parts.next()?.parse().ok()?,
                latency: parts.next().and_then(|got| got.parse().ok()).unwrap_or(0),
                ara: parts.next() == Some("1"),
            }),
            "state" => Some(Reply::State(bytes_of(parts.next().unwrap_or(""))?)),
            "knobs" => {
                let rest = parts.next().unwrap_or("");
                let names = if rest.is_empty() { Vec::new() } else { rest.split('\x1f').map(str::to_string).collect() };
                Some(Reply::Knobs(names))
            }
            "readings" => {
                let rest = parts.next().unwrap_or("");
                let mut found = Vec::new();
                for entry in rest.split('\x1f').filter(|entry| !entry.is_empty()) {
                    let mut bits = entry.split('\x1e');
                    found.push(Reading { name: bits.next()?.to_string(), value: bits.next()?.parse().ok()?, text: bits.next().unwrap_or("").to_string() });
                }
                Some(Reply::Readings(found))
            }
            "value" => Some(Reply::Value(parts.next()?.parse().ok()?)),
            "edited" => Some(Reply::Edited(parts.next()? == "1")),
            "fine" => Some(Reply::Fine),
            FELL => Some(Reply::Fell(parts.next()?.parse().ok()?)),
            "savesong" => Some(Reply::SaveTheSong),
            "undoedit" => Some(Reply::UndoAnEdit),
            "redoedit" => Some(Reply::RedoAnEdit),
            "knobmoved" => Some(Reply::KnobMoved),
            LATENCY_MOVED => Some(Reply::LatencyMoved { seat: parts.next()?.parse().ok()?, frames: parts.next()?.parse().ok()? }),
            NO_WINDOW => Some(Reply::NoWindow(parts.next().unwrap_or("the plugin window would not open").to_string())),
            "trouble" => Some(Reply::Trouble(parts.next().unwrap_or("something went wrong").to_string())),
            _ => None,
        }
    }
}

pub const FELL: &str = "fell";
pub const LATENCY_MOVED: &str = "latencymoved";
pub const NO_WINDOW: &str = "nowindow";

pub enum Came {
    Block,
    Line(String),
}

pub fn read_block_or_line(from: &mut BufReader<impl Read>, audio: &mut Vec<[f32; 2]>) -> std::io::Result<Came> {
    let mut mark = [0u8; 1];
    from.read_exact(&mut mark)?;
    if mark[0] == b'B' {
        read_frames(from, audio)?;
        return Ok(Came::Block);
    }
    let mut rest = String::new();
    from.read_line(&mut rest)?;
    Ok(Came::Line(format!("{}{rest}", mark[0] as char)))
}

pub fn next_line(from: &mut BufReader<impl Read>) -> Option<String> {
    let mut line = String::new();
    match from.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}

const BYTES_A_FRAME: usize = 8;
const FRAMES_A_TRIP: usize = 2_048;
const MOST_FRAMES_A_BLOCK: usize = 1 << 20;

pub fn write_block(out: &mut impl Write, audio: &[[f32; 2]]) -> std::io::Result<()> {
    let frames = audio.len() as u32;
    out.write_all(b"B")?;
    out.write_all(&frames.to_le_bytes())?;
    let mut bytes = [0u8; FRAMES_A_TRIP * BYTES_A_FRAME];
    for lot in audio.chunks(FRAMES_A_TRIP) {
        for (frame, room) in lot.iter().zip(bytes.chunks_exact_mut(BYTES_A_FRAME)) {
            room[..4].copy_from_slice(&frame[0].to_le_bytes());
            room[4..].copy_from_slice(&frame[1].to_le_bytes());
        }
        out.write_all(&bytes[..lot.len() * BYTES_A_FRAME])?;
    }
    out.flush()
}

pub fn read_block(from: &mut impl Read, audio: &mut Vec<[f32; 2]>) -> std::io::Result<()> {
    let mut mark = [0u8; 1];
    from.read_exact(&mut mark)?;
    if mark[0] != b'B' {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "that was not a block of audio"));
    }
    read_frames(from, audio)
}

fn read_frames(from: &mut impl Read, audio: &mut Vec<[f32; 2]>) -> std::io::Result<()> {
    let mut count = [0u8; 4];
    from.read_exact(&mut count)?;
    let frames = u32::from_le_bytes(count) as usize;
    if frames > MOST_FRAMES_A_BLOCK {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "that block of audio was too long to be real"));
    }
    audio.clear();
    audio.reserve(frames);
    let mut bytes = [0u8; FRAMES_A_TRIP * BYTES_A_FRAME];
    let mut left = frames;
    while left > 0 {
        let lot = left.min(FRAMES_A_TRIP);
        from.read_exact(&mut bytes[..lot * BYTES_A_FRAME])?;
        for pair in bytes[..lot * BYTES_A_FRAME].chunks_exact(BYTES_A_FRAME) {
            let one = f32::from_le_bytes([pair[0], pair[1], pair[2], pair[3]]);
            let two = f32::from_le_bytes([pair[4], pair[5], pair[6], pair[7]]);
            audio.push([one, two]);
        }
        left -= lot;
    }
    Ok(())
}

pub fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit((byte >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((byte & 15) as u32, 16).unwrap_or('0'));
    }
    out
}

pub fn bytes_of(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let raw = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in raw.chunks(2) {
        let two = std::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(two, 16).ok()?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ask_survives_the_wire() {
        let asks = [
            Ask::Classes("/a/b.vst3".into()),
            Ask::Load { path: "/a/b.vst3".into(), index: 2, rate: 48_000, block: 512 },
            Ask::Process,
            Ask::ProcessWithSide,
            Ask::ProcessAt(96_000),
            Ask::ProcessAt(-12),
            Ask::Region(Region {
                file: "C:\\Songs\\lead vocal.wav".into(),
                name: "Lead".into(),
                start: 12.5,
                offset: 0.125,
                length: 3.0000000000000004,
                stretch: 1.25,
                tempo: 140.0,
            }),
            Ask::Show,
            Ask::Hide,
            Ask::Save,
            Ask::Knobs,
            Ask::Turn { knob: 3, value: 0.25 },
            Ask::Readings,
            Ask::FromText { knob: 2, text: "-6 dB".into() },
            Ask::Restore(vec![0, 15, 16, 255]),
            Ask::Seat(7),
            Ask::Unload(3),
            Ask::Chain { side: false, links: Vec::new() },
            Ask::Chain { side: true, links: vec![Link::wet(0), Link { seat: 4, mix: 0.35 }, Link::wet(2)] },
            Ask::Timing(Song::default()),
            Ask::Timing(Song { at: 96_000, tempo: 142.5, beats: 6, beat_unit: 8, playing: true, recording: true }),
            Ask::Quit,
        ];
        for ask in asks {
            let mut written = Vec::new();
            ask.write(&mut written).unwrap();
            let text = String::from_utf8(written).unwrap();
            assert_eq!(Ask::read(&text), Some(ask));
        }
    }

    struct Counting {
        bytes: Vec<u8>,
        writes: usize,
    }

    impl Write for Counting {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_block_of_any_length_survives_the_wire() {
        for frames in [0, 1, 2, FRAMES_A_TRIP - 1, FRAMES_A_TRIP, FRAMES_A_TRIP + 1, 16_384] {
            let audio: Vec<[f32; 2]> = (0..frames).map(|at| [at as f32 * 0.5, -(at as f32)]).collect();
            let mut written = Counting { bytes: Vec::new(), writes: 0 };
            write_block(&mut written, &audio).unwrap();
            let mut back = vec![[9.0f32; 2]; 3];
            read_block(&mut &written.bytes[..], &mut back).unwrap();
            assert_eq!(back, audio, "{frames} frames came back changed");
        }
    }

    #[test]
    fn a_block_goes_down_the_pipe_in_a_handful_of_writes() {
        let audio = vec![[0.25f32, -0.25]; 16_384];
        let mut written = Counting { bytes: Vec::new(), writes: 0 };
        write_block(&mut written, &audio).unwrap();
        assert!(written.writes <= 2 + audio.len() / FRAMES_A_TRIP, "it took {} writes", written.writes);
        assert_eq!(written.bytes.len(), 5 + audio.len() * BYTES_A_FRAME);
    }

    #[test]
    fn a_block_claiming_more_audio_than_any_song_sends_is_refused() {
        let mut claimed = b"B".to_vec();
        claimed.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut back = Vec::new();
        let refused = read_block(&mut &claimed[..], &mut back).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData);
        assert!(back.capacity() <= MOST_FRAMES_A_BLOCK, "room for {} frames was set aside", back.capacity());
        let mut printed = BufReader::new(&b"Build 1.0 of some plugin\n"[..]);
        assert!(read_block_or_line(&mut printed, &mut back).is_err(), "a plugin's own printing was taken for audio");
        let longest = vec![[0.5f32, -0.5]; MOST_FRAMES_A_BLOCK];
        let mut written = Vec::new();
        write_block(&mut written, &longest).unwrap();
        read_block(&mut &written[..], &mut back).unwrap();
        assert_eq!(back.len(), MOST_FRAMES_A_BLOCK);
    }

    #[test]
    fn a_crash_report_is_told_apart_from_a_block() {
        let audio = vec![[0.5f32, -0.5]; 32];
        let mut written = Vec::new();
        write_block(&mut written, &audio).unwrap();
        Reply::Fell(9).write(&mut written).unwrap();
        let mut reading = BufReader::new(&written[..]);
        let mut back = Vec::new();
        assert!(matches!(read_block_or_line(&mut reading, &mut back), Ok(Came::Block)));
        assert_eq!(back, audio);
        let Ok(Came::Line(line)) = read_block_or_line(&mut reading, &mut back) else { panic!("the crash report did not come back") };
        assert_eq!(Reply::read(&line), Some(Reply::Fell(9)));
    }

    #[test]
    fn every_reply_survives_the_wire() {
        let replies = [
            Reply::Classes(vec!["One".into(), "Two".into()]),
            Reply::Loaded { inputs: 2, outputs: 2, latency: 64, ara: false },
            Reply::Loaded { inputs: 2, outputs: 2, latency: 0, ara: true },
            Reply::State(vec![1, 2, 3, 250]),
            Reply::Knobs(vec!["Threshold".into(), "Ratio".into()]),
            Reply::Readings(vec![
                Reading { name: "Gain".into(), value: 0.5, text: "-6.0 dB".into() },
                Reading { name: "Band 1 Frequency".into(), value: 0.25, text: String::new() },
            ]),
            Reply::Readings(Vec::new()),
            Reply::Value(0.75),
            Reply::Fine,
            Reply::Fell(5),
            Reply::SaveTheSong,
            Reply::UndoAnEdit,
            Reply::RedoAnEdit,
            Reply::KnobMoved,
            Reply::LatencyMoved { seat: 0, frames: 1_024 },
            Reply::LatencyMoved { seat: 3, frames: 0 },
            Reply::NoWindow("this plugin has no window".into()),
            Reply::Trouble("it broke".into()),
        ];
        for reply in replies {
            let mut written = Vec::new();
            reply.write(&mut written).unwrap();
            let text = String::from_utf8(written).unwrap();
            assert_eq!(Reply::read(&text), Some(reply));
        }
    }
}

#[cfg(test)]
mod older_tests {
    use super::*;

    #[test]
    fn a_host_that_says_nothing_about_ara_is_not_ara() {
        assert_eq!(Reply::read("loaded\t2\t2\t64\n"), Some(Reply::Loaded { inputs: 2, outputs: 2, latency: 64, ara: false }));
        assert_eq!(Reply::read("loaded\t2\t2\n"), Some(Reply::Loaded { inputs: 2, outputs: 2, latency: 0, ara: false }));
    }

    #[test]
    fn a_tab_in_a_clip_name_does_not_break_the_line() {
        let region = Region {
            file: "a.wav".into(),
            name: "two\twords".into(),
            start: 0.0,
            offset: 0.0,
            length: 1.0,
            stretch: 1.0,
            tempo: 120.0,
        };
        let mut written = Vec::new();
        Ask::Region(region.clone()).write(&mut written).unwrap();
        let Some(Ask::Region(back)) = Ask::read(&String::from_utf8(written).unwrap()) else { panic!("it did not come back") };
        assert_eq!(back.name, "two words");
        assert_eq!(back.length, region.length);
    }
}

#[cfg(test)]
mod reading_tests {
    use super::*;

    #[test]
    fn odd_characters_in_knob_text_do_not_break_the_line() {
        let reply = Reply::Readings(vec![Reading { name: "Mix\tWet".into(), value: 1.0, text: "100\n%".into() }]);
        let mut written = Vec::new();
        reply.write(&mut written).unwrap();
        let text = String::from_utf8(written).unwrap();
        assert_eq!(text.matches('\n').count(), 1);
        assert_eq!(Reply::read(&text), Some(Reply::Readings(vec![Reading { name: "Mix Wet".into(), value: 1.0, text: "100 %".into() }])));
    }
}
