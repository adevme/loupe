use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use loupe_stock::{Effect, Meter, SILENT_LUFS};

use crate::encode::{Format, Writer};
use crate::model::{Frames, Project, Track};
use crate::wav;

pub const BLOCK: usize = 16_384;
const STEMS_FOLDER: &str = "Stems";
const NOT_IN_FILE_NAMES: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
const MEASURING: &str = "measuring.wav";
const METER_STEPS_PER_SECOND: u32 = 10;
pub const TRUE_PEAK_CEILING: f32 = -1.0;
const LOWEST_TARGET: f32 = -60.0;
const MOST_HELD_FRAMES: Frames = 1 << 26;
const METER_NANOSECONDS_A_FRAME: f64 = 18.0;
const READING_BACK_NANOSECONDS_A_FRAME: f64 = 3.0;
const RENDER_NANOSECONDS_A_UNIT: f64 = 1.0;
const PLUGIN_SLOT_UNITS: f32 = 8.0;
const FRAMES_BEFORE_TIMING_A_STAGE: Frames = BLOCK as Frames * 4;
const TIMING_VARIABLE: &str = "LOUPE_EXPORT_TIMING";
const TIMING_FILE: &str = "timing.txt";

pub struct ExportPlan {
    pub folder: PathBuf,
    pub name: String,
    pub split: bool,
    pub range: Option<(Frames, Frames)>,
    pub project_file: String,
    pub format: Format,
    pub dither: bool,
    pub normalise: Normalise,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Normalise {
    Off,
    Peak(f32),
    Loudness(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    pub loudness: f32,
    pub true_peak: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gain {
    pub decibels: f32,
    pub note: Option<String>,
}

impl Gain {
    fn unchanged(note: Option<&str>) -> Self {
        Self { decibels: 0.0, note: note.map(str::to_string) }
    }

    fn linear(&self) -> f32 {
        10f32.powf(self.decibels / 20.0)
    }
}

fn signed(decibels: f32) -> String {
    format!("{decibels:+.1} dB")
}

impl Normalise {
    pub fn key(self) -> String {
        match self {
            Normalise::Off => "off".to_string(),
            Normalise::Peak(decibels) => format!("peak {decibels}"),
            Normalise::Loudness(lufs) => format!("lufs {lufs}"),
        }
    }

    pub fn from_key(text: &str) -> Option<Self> {
        let text = text.trim();

        if text == "off" {
            return Some(Normalise::Off);
        }
        let (kind, number) = text.split_once(' ')?;
        let target = number.trim().parse::<f32>().ok().filter(|target| (LOWEST_TARGET..=0.0).contains(target))?;
        match kind {
            "peak" => Some(Normalise::Peak(target)),
            "lufs" => Some(Normalise::Loudness(target)),
            _ => None,
        }
    }

    pub fn gain(self, levels: Levels) -> Gain {
        if self == Normalise::Off {
            return Gain::unchanged(None);
        }

        if levels.true_peak <= SILENT_LUFS {
            return Gain::unchanged(Some("Not normalised: the export is silent."));
        }
        match self {
            Normalise::Off => Gain::unchanged(None),
            Normalise::Peak(target) => {
                let decibels = target - levels.true_peak;
                Gain { decibels, note: Some(format!("Normalised to a true peak of {target} dBTP ({}).", signed(decibels))) }
            }
            Normalise::Loudness(target) => {
                if levels.loudness <= SILENT_LUFS {
                    return Gain::unchanged(Some("Not normalised: too quiet to measure its loudness."));
                }
                let wanted = target - levels.loudness;
                let room = TRUE_PEAK_CEILING - levels.true_peak;

                if wanted <= room {
                    let note = format!("Normalised to {target} LUFS ({}), true peak {:.1} dBTP.", signed(wanted), levels.true_peak + wanted);
                    Gain { decibels: wanted, note: Some(note) }
                } else {
                    let note = format!(
                        "Reached {:.1} LUFS, not {target}: getting there would take the true peak over {TRUE_PEAK_CEILING} dBTP, so the gain stopped at {}.",
                        levels.loudness + room,
                        signed(room)
                    );
                    Gain { decibels: room, note: Some(note) }
                }
            }
        }
    }
}

impl fmt::Display for Normalise {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Normalise::Off => f.write_str("Off"),
            Normalise::Peak(decibels) => write!(f, "True peak at {decibels} dBTP"),
            Normalise::Loudness(lufs) => write!(f, "Loudness at {lufs} LUFS integrated"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stage {
    pub what: &'static str,
    pub frames: Frames,
    pub render_units: f32,
    pub other_nanoseconds_a_frame: f64,
}

impl Stage {
    fn nanoseconds(&self, frames: Frames, nanoseconds_a_unit: f64, other_pace: f64) -> f64 {
        frames as f64 * (self.other_nanoseconds_a_frame * other_pace + self.render_units as f64 * nanoseconds_a_unit)
    }
}

pub(crate) fn render_units(project: &Project) -> f32 {
    let mut units = 1.0 + PLUGIN_SLOT_UNITS * project.master_fx.len() as f32;

    for track in &project.tracks {
        units += 1.0 + PLUGIN_SLOT_UNITS * track.fx.len() as f32;

        for clip in &track.clips {
            units += PLUGIN_SLOT_UNITS * clip.fx.len() as f32;
        }
    }
    units
}

pub(crate) fn stages_of(project: &Project, plan: &ExportPlan, span: Frames, stems: &[&Track], held_in_memory: bool) -> Vec<Stage> {
    let encoding = plan.format.nanoseconds_a_frame();
    let mut stages = Vec::with_capacity(2 + stems.len());

    if plan.normalise == Normalise::Off {
        stages.push(Stage { what: "render and encode", frames: span, render_units: render_units(project), other_nanoseconds_a_frame: encoding });
    } else {
        let spilling = if held_in_memory { 0.0 } else { Format::WavFloat.nanoseconds_a_frame() };
        stages.push(Stage {
            what: "render and measure",
            frames: span,
            render_units: render_units(project),
            other_nanoseconds_a_frame: METER_NANOSECONDS_A_FRAME + spilling,
        });
        let reading = if held_in_memory { 0.0 } else { READING_BACK_NANOSECONDS_A_FRAME };
        stages.push(Stage { what: "encode the mix", frames: span, render_units: 0.0, other_nanoseconds_a_frame: reading + encoding });
    }

    if !stems.is_empty() {
        stages.push(Stage {
            what: "render the stems",
            frames: span,
            render_units: render_units(project),
            other_nanoseconds_a_frame: encoding * stems.len() as f64,
        });
    }
    stages
}

pub const STOPPED: &str = "the export was stopped";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Going {
    pub done: f32,
    pub left: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Buckets {
    plugins: Duration,
    render: Duration,
    meter: Duration,
    encode: Duration,
    files: Duration,
}

#[derive(Clone, Copy, Debug)]
struct Ran {
    what: &'static str,
    frames: Frames,
    taken: Duration,
}

pub(crate) struct Timing {
    wanted: bool,
    began: Instant,
    buckets: Buckets,
    ran: Vec<Ran>,
    plugin_nanoseconds: u64,
    spending: crate::render::PluginSpending,
}

fn microseconds_a_frame(taken: Duration, frames: Frames) -> f64 {
    if frames == 0 {
        return 0.0;
    }
    taken.as_secs_f64() * 1_000_000.0 / frames as f64
}

impl Timing {
    fn new() -> Self {
        Self {
            wanted: std::env::var_os(TIMING_VARIABLE).is_some_and(|said| said != "0"),
            began: Instant::now(),
            buckets: Buckets::default(),
            ran: Vec::new(),
            plugin_nanoseconds: 0,
            spending: crate::render::PluginSpending::default(),
        }
    }

    fn took_from_the_plugins(&mut self, now: u64) -> Duration {
        let since = now.saturating_sub(self.plugin_nanoseconds);
        self.plugin_nanoseconds = now;
        Duration::from_nanos(since)
    }

    fn summary(&self, project: &Project, frames: Frames, rate: u32) -> String {
        let whole = self.began.elapsed();
        let counted = [
            ("plugins", self.buckets.plugins),
            ("render", self.buckets.render),
            ("meter", self.buckets.meter),
            ("encode", self.buckets.encode),
            ("files", self.buckets.files),
        ];
        let named: Duration = counted.iter().map(|(_, taken)| *taken).sum();
        let clips: usize = project.tracks.iter().map(|track| track.clips.len()).sum();
        let plugins: usize = project.master_fx.len()
            + project
                .tracks
                .iter()
                .map(|track| track.fx.len() + track.clips.iter().map(|clip| clip.fx.len()).sum::<usize>())
                .sum::<usize>();
        let mut out = String::new();
        out.push_str("Loupe export timing\n\n");
        out.push_str(&format!("project    {} tracks, {clips} clips, {plugins} plugins\n", project.tracks.len()));
        out.push_str(&format!("plugins    {} running, {} held back\n", self.spending.running, self.spending.held_back));

        if self.spending.waves > 0 {
            out.push_str(&format!(
                "waves      {} of {:.1} tracks on average, up to {} at once\n",
                self.spending.waves,
                self.spending.tracks_in_waves as f64 / self.spending.waves as f64,
                self.spending.at_once
            ));
        }
        out.push_str(&format!("frames     {frames} at {rate} Hz\n"));
        out.push_str(&format!("whole      {:>10.3} s  {:>8.2} us a frame\n\n", whole.as_secs_f64(), microseconds_a_frame(whole, frames)));

        for (what, taken) in counted {
            let share = if whole.as_secs_f64() > 0.0 { taken.as_secs_f64() / whole.as_secs_f64() * 100.0 } else { 0.0 };
            out.push_str(&format!(
                "{what:<10} {:>10.3} s  {:>8.2} us a frame  {share:>5.1}%\n",
                taken.as_secs_f64(),
                microseconds_a_frame(taken, frames)
            ));
        }
        let elsewhere = whole.saturating_sub(named);
        let share = if whole.as_secs_f64() > 0.0 { elsewhere.as_secs_f64() / whole.as_secs_f64() * 100.0 } else { 0.0 };
        out.push_str(&format!(
            "{:<10} {:>10.3} s  {:>8.2} us a frame  {share:>5.1}%\n\nstages\n",
            "elsewhere",
            elsewhere.as_secs_f64(),
            microseconds_a_frame(elsewhere, frames)
        ));

        for (at, ran) in self.ran.iter().enumerate() {
            out.push_str(&format!(
                "{:<2} {:<20} {:>10} frames  {:>10.3} s  {:>8.2} us a frame\n",
                at + 1,
                ran.what,
                ran.frames,
                ran.taken.as_secs_f64(),
                microseconds_a_frame(ran.taken, ran.frames)
            ));
        }
        out
    }
}

pub(crate) struct Pacer<'a> {
    report: &'a dyn Fn(Going) -> bool,
    clock: &'a dyn Fn() -> Instant,
    stages: Vec<Stage>,
    at: usize,
    done: Frames,
    stages_before: f64,
    stage_begun: Instant,
    rendering: f64,
    nanoseconds_a_unit: f64,
    other_pace: f64,
    highest: f32,
    stopped: bool,
    timing: Timing,
}

impl<'a> Pacer<'a> {
    pub fn new(report: &'a dyn Fn(Going) -> bool, stages: Vec<Stage>) -> Self {
        Self::timed_by(report, stages, &Instant::now)
    }

    pub fn timed_by(report: &'a dyn Fn(Going) -> bool, stages: Vec<Stage>, clock: &'a dyn Fn() -> Instant) -> Self {
        Self {
            report,
            clock,
            stages,
            at: 0,
            done: 0,
            stages_before: 0.0,
            stage_begun: clock(),
            rendering: 0.0,
            nanoseconds_a_unit: RENDER_NANOSECONDS_A_UNIT,
            other_pace: 1.0,
            highest: 0.0,
            stopped: false,
            timing: Timing::new(),
        }
    }

    pub fn now(&self) -> Instant {
        (self.clock)()
    }

    pub fn timing_wanted(&self) -> bool {
        self.timing.wanted
    }

    pub fn spent_rendering(&mut self, taken: Duration, plugin_nanoseconds: u64) {
        let plugins = self.timing.took_from_the_plugins(plugin_nanoseconds);
        self.timing.buckets.plugins += plugins;
        self.timing.buckets.render += taken.saturating_sub(plugins);
    }

    pub fn spent_metering(&mut self, taken: Duration) {
        self.timing.buckets.meter += taken;
    }

    pub fn spent_encoding(&mut self, taken: Duration) {
        self.timing.buckets.encode += taken;
    }

    pub fn spent_on_files(&mut self, taken: Duration) {
        self.timing.buckets.files += taken;
    }

    pub fn saw_the_plugins(&mut self, spending: crate::render::PluginSpending) {
        self.timing.spending = spending;
    }

    pub fn summary(&self, project: &Project, frames: Frames, rate: u32) -> String {
        self.timing.summary(project, frames, rate)
    }

    fn left(&self) -> f64 {
        let mut left = 0.0;

        if let Some(stage) = self.stages.get(self.at) {
            left += stage.nanoseconds(stage.frames.saturating_sub(self.done), self.nanoseconds_a_unit, self.other_pace);
        }

        for stage in self.stages.iter().skip(self.at + 1) {
            left += stage.nanoseconds(stage.frames, self.nanoseconds_a_unit, self.other_pace);
        }
        left
    }

    fn into_the_stage(&self) -> Duration {
        self.now().saturating_duration_since(self.stage_begun)
    }

    fn stage_timed(&self) -> bool {
        self.done >= FRAMES_BEFORE_TIMING_A_STAGE
    }

    fn spent(&self) -> f64 {
        let this_stage = match self.stages.get(self.at) {
            Some(stage) if !self.stage_timed() => stage.nanoseconds(self.done, self.nanoseconds_a_unit, self.other_pace),
            _ => self.into_the_stage().as_nanos() as f64,
        };
        self.stages_before + this_stage
    }

    fn time_the_stage(&mut self) {
        let Some(stage) = self.stages.get(self.at) else { return };

        if !self.stage_timed() {
            return;
        }
        let done = self.done as f64;
        let figured = done * stage.other_nanoseconds_a_frame;
        let apart_from_the_render = self.into_the_stage().as_nanos() as f64 - self.rendering;

        if figured > 0.0 && apart_from_the_render > 0.0 {
            self.other_pace = apart_from_the_render / figured;
        }

        if stage.render_units > 0.0 && self.rendering > 0.0 {
            self.nanoseconds_a_unit = self.rendering / (done * stage.render_units as f64);
        }
    }

    fn tell(&mut self) {
        let spent = self.spent();
        let left = self.left();
        let whole = spent + left;
        let fraction = if whole > 0.0 { (spent / whole) as f32 } else { 0.0 };
        self.highest = self.highest.max(fraction.clamp(0.0, 1.0));
        self.stopped |= !(self.report)(Going { done: self.highest, left: Duration::from_nanos(left.max(0.0) as u64) });
    }

    pub fn wrote(&mut self, frames: Frames, rendering: Duration) {
        self.done += frames;
        self.rendering += rendering.as_nanos() as f64;
        self.time_the_stage();
        self.tell();
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    pub fn finished_a_stage(&mut self) {
        let taken = self.into_the_stage();

        if self.timing.wanted {
            let what = self.stages.get(self.at).map_or("the rest", |stage| stage.what);
            self.timing.ran.push(Ran { what, frames: self.done, taken });
        }
        self.stages_before += taken.as_nanos() as f64;
        self.stage_begun = self.now();
        self.done = 0;
        self.rendering = 0.0;
        self.at += 1;
        self.tell();
    }
}

pub fn export(project: &Project, plan: &ExportPlan, progress: &dyn Fn(Going) -> bool) -> Result<Option<String>, String> {
    export_through(project, plan, progress, None)
}

pub fn export_through(
    project: &Project,
    plan: &ExportPlan,
    progress: &dyn Fn(Going) -> bool,
    chains: Option<&mut (dyn crate::render::Chains + '_)>,
) -> Result<Option<String>, String> {
    export_timed_by(project, plan, progress, chains, &Instant::now)
}

fn export_timed_by(
    project: &Project,
    plan: &ExportPlan,
    progress: &dyn Fn(Going) -> bool,
    mut chains: Option<&mut (dyn crate::render::Chains + '_)>,
    clock: &dyn Fn() -> Instant,
) -> Result<Option<String>, String> {
    let (from, to) = plan.range.unwrap_or((0, project.length()));

    if to <= from {
        return Err("there is nothing to export".into());
    }
    let failed = |what: &Path, why: io::Error| format!("{}: {why}", what.display());
    fs::create_dir_all(&plan.folder).map_err(|why| failed(&plan.folder, why))?;

    let stems: Vec<&Track> =
        if plan.split { project.tracks.iter().filter(|track| !track.muted).collect() } else { Vec::new() };
    let measuring = plan.normalise != Normalise::Off;
    let span = to - from;
    let in_memory = span <= MOST_HELD_FRAMES;
    let mut pacer = Pacer::timed_by(progress, stages_of(project, plan, span, &stems, in_memory), clock);

    let extension = plan.format.extension();
    let mix = plan.folder.join(format!("{}.{extension}", plan.name));
    let lead = chains.as_deref().map_or(0, |racks| racks.master_latency()) as Frames;
    let whole = Reach { from, frames: span, rings_out: plan.range.is_none(), lead };
    let (gain, written) = if measuring {
        let spilt = plan.folder.join(format!("{}.{MEASURING}", plan.name));
        let mut mixdown = if in_memory { Mixed::Memory(Vec::new()) } else { Mixed::Spilt(spilt.clone()) };
        let made = measure_into(&mut mixdown, project, whole, &mut pacer, chains.as_deref_mut()).and_then(|(levels, written)| {
            pacer.finished_a_stage();
            let gain = plan.normalise.gain(levels);
            write_mixdown(&mixdown, &mix, plan, project.rate, written, gain.linear(), &mut pacer)?;
            pacer.finished_a_stage();
            Ok((gain, written))
        });
        let _ = fs::remove_file(&spilt);
        made.map_err(|why| failed(&mix, why))?
    } else {
        let written = write_file(&mix, plan.format, plan.dither, project, whole, 1.0, &mut pacer, chains.as_deref_mut())
            .map_err(|why| failed(&mix, why))?;
        pacer.finished_a_stage();
        (Gain::unchanged(None), written)
    };
    let copy = plan.folder.join(format!("{}.lp", plan.name));
    let began = Instant::now();
    fs::write(&copy, &plan.project_file).map_err(|why| failed(&copy, why))?;
    pacer.spent_on_files(began.elapsed());

    if plan.split {
        let stems_folder = plan.folder.join(STEMS_FOLDER);
        fs::create_dir_all(&stems_folder).map_err(|why| failed(&stems_folder, why))?;
        write_stems(&stems_folder, &stems, plan.format, plan.dither, project, Reach::fixed(from, written, 0), gain.linear(), &mut pacer, chains.as_deref_mut())?;
        pacer.finished_a_stage();
    }
    let mut notes: Vec<String> = gain.note.into_iter().collect();

    if pacer.timing_wanted() {
        if let Some(racks) = chains.as_deref() {
            pacer.saw_the_plugins(racks.plugin_spending());
        }
        let told = pacer.summary(project, span, project.rate);
        eprint!("{told}");
        let beside = plan.folder.join(format!("{}.{TIMING_FILE}", plan.name));
        match fs::write(&beside, &told) {
            Ok(()) => notes.push(format!("Stage timings are in {}.", beside.display())),
            Err(why) => notes.push(format!("The stage timings could not be written: {why}")),
        }
    }
    let written_rate = Format::mp3_rate(project.rate);

    if plan.format == Format::Mp3Cbr320 && written_rate != project.rate {
        notes.push(format!("MP3 stops at 48 kHz, so it was written at {written_rate} Hz."));
    }
    Ok((!notes.is_empty()).then(|| notes.join(" ")))
}

pub fn render_to_wav(project: &Project, path: &Path, from: Frames, to: Frames) -> Result<(), String> {
    render_to_wav_through(project, path, from, to, None)
}

pub fn render_to_wav_through(
    project: &Project,
    path: &Path,
    from: Frames,
    to: Frames,
    chains: Option<&mut (dyn crate::render::Chains + '_)>,
) -> Result<(), String> {
    if to <= from {
        return Err("there is nothing to write".into());
    }
    let quiet = |_: Going| true;
    let span = to - from;
    let mut pacer = Pacer::new(&quiet, vec![Stage {
        what: "render and encode",
        frames: span,
        render_units: render_units(project),
        other_nanoseconds_a_frame: Format::WavFloat.nanoseconds_a_frame(),
    }]);
    let lead = chains.as_deref().map_or(0, |racks| racks.master_latency()) as Frames;
    write_file(path, Format::WavFloat, false, project, Reach::fixed(from, span, lead), 1.0, &mut pacer, chains)
        .map(|_| ())
        .map_err(|why| format!("{}: {why}", path.display()))
}

pub fn render_stems_through(
    project: &Project,
    folder: &Path,
    from: Frames,
    to: Frames,
    chains: Option<&mut (dyn crate::render::Chains + '_)>,
) -> Result<Vec<PathBuf>, String> {
    if to <= from {
        return Err("there is nothing to write".into());
    }
    let stems: Vec<&Track> = project.tracks.iter().filter(|track| !track.muted).collect();

    if stems.is_empty() {
        return Err("every track is muted, so there is nothing to write".into());
    }
    fs::create_dir_all(folder).map_err(|why| format!("{}: {why}", folder.display()))?;
    let quiet = |_: Going| true;
    let span = to - from;
    let mut pacer = Pacer::new(&quiet, vec![Stage {
        what: "render and encode",
        frames: span,
        render_units: render_units(project),
        other_nanoseconds_a_frame: Format::WavFloat.nanoseconds_a_frame(),
    }]);
    write_stems(folder, &stems, Format::WavFloat, false, project, Reach::fixed(from, span, 0), 1.0, &mut pacer, chains)
}

pub fn next_version_folder(exports: &Path) -> PathBuf {
    let taken = fs::read_dir(exports)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().to_string_lossy().strip_prefix('V')?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    exports.join(format!("V{}", taken + 1))
}

fn unused_name(wanted: &str, used: &mut Vec<String>) -> String {
    let safe: String = wanted.trim().chars().filter(|c| !NOT_IN_FILE_NAMES.contains(c)).collect();
    let base = if safe.is_empty() { "Track".to_string() } else { safe };
    let mut name = base.clone();
    let mut copy = 2;

    while used.iter().any(|taken| taken.eq_ignore_ascii_case(&name)) {
        name = format!("{base} {copy}");
        copy += 1;
    }
    used.push(name.clone());
    name
}

fn amplify(block: &mut [[f32; 2]], gain: f32) {
    if gain != 1.0 {
        for frame in block {
            frame[0] *= gain;
            frame[1] *= gain;
        }
    }
}

type Takes<'a> = dyn FnMut(&mut [[f32; 2]], &crate::render::Mixdown) -> io::Result<()> + 'a;

const QUIET_TAIL: f32 = 1.0e-4;
const MOST_TAIL_SECONDS: Frames = 30;
const KNOB_AUTOMATION_STEP: usize = 512;

fn turns_knobs(project: &Project) -> bool {
    use crate::envelope::Target;
    project.envelopes.iter().any(|shape| matches!(shape.target, Target::TrackFx { .. } | Target::ClipFx { .. } | Target::MasterFx { .. }))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reach {
    pub from: Frames,
    pub frames: Frames,
    pub rings_out: bool,
    pub lead: Frames,
}

impl Reach {
    fn fixed(from: Frames, frames: Frames, lead: Frames) -> Self {
        Self { from, frames, rings_out: false, lead }
    }
}

fn render_into(
    project: &Project,
    reach: Reach,
    pacer: &mut Pacer<'_>,
    mut chains: Option<&mut (dyn crate::render::Chains + '_)>,
    take: &mut Takes<'_>,
) -> io::Result<Frames> {
    let most = match turns_knobs(project) {
        true => KNOB_AUTOMATION_STEP,
        false => BLOCK,
    };
    let mut block = vec![[0.0f32; 2]; most];
    let mut spare = crate::render::Mixdown::default();
    let mut pos = reach.from;
    let mut skip = reach.lead as usize;
    let mut written: Frames = 0;
    let mut held_quiet: Vec<[f32; 2]> = Vec::new();
    let longest_tail = MOST_TAIL_SECONDS * project.rate as Frames;
    let quiet_enough = (project.rate as usize).max(1);
    let mut rendering_untold = Duration::ZERO;
    loop {
        let ringing = written >= reach.frames;

        if ringing && (!reach.rings_out || written + held_quiet.len() as Frames >= reach.frames + longest_tail) {
            break;
        }
        let count = match ringing {
            true => most,
            false => most.min((reach.frames - written) as usize + skip),
        };
        let began = pacer.now();
        crate::render::render_through(project, pos, &mut block[..count], &mut spare, chains.as_deref_mut());
        let taken = pacer.now().saturating_duration_since(began);
        rendering_untold += taken;

        if pacer.timing_wanted() {
            let plugins = chains.as_deref().map_or(0, |racks| racks.plugin_spending().nanoseconds);
            pacer.spent_rendering(taken, plugins);
        }
        pos += count as Frames;
        let dropped = skip.min(count);
        skip -= dropped;
        let kept = &mut block[dropped..count];

        if kept.is_empty() {
            continue;
        }

        if ringing {
            if crate::render::loudest(kept) < QUIET_TAIL {
                held_quiet.extend_from_slice(kept);

                if held_quiet.len() >= quiet_enough {
                    break;
                }
                continue;
            }

            if !held_quiet.is_empty() {
                take(&mut held_quiet, &spare)?;
                written += held_quiet.len() as Frames;
                pacer.wrote(held_quiet.len() as Frames, std::mem::take(&mut rendering_untold));
                held_quiet.clear();
            }
        }
        take(kept, &spare)?;
        written += kept.len() as Frames;
        pacer.wrote(kept.len() as Frames, std::mem::take(&mut rendering_untold));

        if pacer.stopped() {
            return Err(io::Error::other(STOPPED));
        }
    }
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
fn write_file(
    path: &Path,
    format: Format,
    dither: bool,
    project: &Project,
    reach: Reach,
    gain: f32,
    pacer: &mut Pacer<'_>,
    chains: Option<&mut (dyn crate::render::Chains + '_)>,
) -> io::Result<Frames> {
    let mut writer = timed_on_files(pacer, || Writer::create(path, format, project.rate, reach.frames, dither))?;
    let mut encoding = Duration::ZERO;
    let written = render_into(project, reach, pacer, chains, &mut |block, _| {
        amplify(block, gain);
        let began = Instant::now();
        let went = writer.push(block);
        encoding += began.elapsed();
        went
    })?;
    pacer.spent_encoding(encoding);
    timed_on_files(pacer, || writer.finish())?;
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
fn write_stems(
    folder: &Path,
    stems: &[&Track],
    format: Format,
    dither: bool,
    project: &Project,
    reach: Reach,
    gain: f32,
    pacer: &mut Pacer<'_>,
    chains: Option<&mut (dyn crate::render::Chains + '_)>,
) -> Result<Vec<PathBuf>, String> {
    let failed = |what: &Path, why: io::Error| format!("{}: {why}", what.display());
    let extension = format.extension();
    let mut used: Vec<String> = Vec::new();
    let mut writing = Vec::with_capacity(stems.len());

    for track in stems {
        let at = project.tracks.iter().position(|other| other.id == track.id);
        let file = folder.join(format!("{}.{extension}", unused_name(&track.name, &mut used)));
        let writer = timed_on_files(pacer, || Writer::create(&file, format, project.rate, reach.frames, dither))
            .map_err(|why| failed(&file, why))?;
        writing.push((at, file, writer));
    }
    let mut leaving = vec![[0.0f32; 2]; BLOCK];
    let mut encoding = Duration::ZERO;
    render_into(project, reach, pacer, chains, &mut |block, spare| {
        let count = block.len();

        for (at, _, writer) in writing.iter_mut() {
            match at.and_then(|at| spare.tap(at, count)) {
                Some(audio) => leaving[..count].copy_from_slice(audio),
                None => leaving[..count].fill([0.0; 2]),
            }
            amplify(&mut leaving[..count], gain);
            let began = Instant::now();
            writer.push(&leaving[..count])?;
            encoding += began.elapsed();
        }
        Ok(())
    })
    .map_err(|why| failed(folder, why))?;
    pacer.spent_encoding(encoding);
    let mut written = Vec::with_capacity(writing.len());

    for (_, file, writer) in writing {
        timed_on_files(pacer, || writer.finish()).map_err(|why| failed(&file, why))?;
        written.push(file);
    }
    Ok(written)
}

fn timed_on_files<T>(pacer: &mut Pacer<'_>, work: impl FnOnce() -> T) -> T {
    let began = Instant::now();
    let done = work();
    pacer.spent_on_files(began.elapsed());
    done
}


fn levels_of(meter: &mut Meter, rate: u32) -> Levels {
    let mut last_step = vec![[0.0f32; 2]; (rate / METER_STEPS_PER_SECOND) as usize];
    meter.process(&mut last_step);
    let readings = meter.readings();
    Levels { loudness: readings.integrated(), true_peak: readings.peak() }
}

enum Mixed {
    Memory(Vec<[f32; 2]>),
    Spilt(PathBuf),
}

fn measure_into(
    mixdown: &mut Mixed,
    project: &Project,
    reach: Reach,
    pacer: &mut Pacer<'_>,
    chains: Option<&mut (dyn crate::render::Chains + '_)>,
) -> io::Result<(Levels, Frames)> {
    let mut meter = Meter::new();
    meter.prepare(project.rate as f32);
    let written;
    match mixdown {
        Mixed::Memory(kept) => {
            kept.reserve(reach.frames as usize);
            let mut metering = Duration::ZERO;
            written = render_into(project, reach, pacer, chains, &mut |block, _| {
                let began = Instant::now();
                meter.process(block);
                metering += began.elapsed();
                kept.extend_from_slice(block);
                Ok(())
            })?;
            pacer.spent_metering(metering);
        }
        Mixed::Spilt(path) => {
            let mut writer = timed_on_files(pacer, || Writer::create(path, Format::WavFloat, project.rate, reach.frames, false))?;
            let mut metering = Duration::ZERO;
            let mut spilling = Duration::ZERO;
            written = render_into(project, reach, pacer, chains, &mut |block, _| {
                let began = Instant::now();
                meter.process(block);
                let metered = began.elapsed();
                metering += metered;
                let went = writer.push(block);
                spilling += began.elapsed() - metered;
                went
            })?;
            pacer.spent_metering(metering);
            pacer.spent_on_files(spilling);
            timed_on_files(pacer, || writer.finish())?;
        }
    }
    let began = Instant::now();
    let levels = levels_of(&mut meter, project.rate);
    pacer.spent_metering(began.elapsed());
    Ok((levels, written))
}

fn write_mixdown(
    mixdown: &Mixed,
    path: &Path,
    plan: &ExportPlan,
    rate: u32,
    frames: Frames,
    gain: f32,
    pacer: &mut Pacer<'_>,
) -> io::Result<()> {
    let mut writer = timed_on_files(pacer, || Writer::create(path, plan.format, rate, frames, plan.dither))?;
    let mut block = vec![[0.0f32; 2]; BLOCK];
    let mut encoding = Duration::ZERO;
    let mut reading = Duration::ZERO;
    match mixdown {
        Mixed::Memory(kept) => {
            for part in kept.chunks(BLOCK) {
                block[..part.len()].copy_from_slice(part);
                amplify(&mut block[..part.len()], gain);
                let began = Instant::now();
                let went = writer.push(&block[..part.len()]);
                encoding += began.elapsed();
                went?;
                pacer.wrote(part.len() as Frames, Duration::ZERO);

                if pacer.stopped() {
                    return Err(io::Error::other(STOPPED));
                }
            }
        }
        Mixed::Spilt(held) => {
            let mut input = timed_on_files(pacer, || File::open(held).map(BufReader::new))?;
            let mut header = [0u8; wav::HEADER_BYTES as usize];
            timed_on_files(pacer, || input.read_exact(&mut header))?;
            let mut bytes = vec![0u8; BLOCK * 8];
            let mut left = frames;

            while left > 0 {
                let count = BLOCK.min(left as usize);
                let began = Instant::now();
                let came = input.read_exact(&mut bytes[..count * 8]);
                reading += began.elapsed();
                came?;

                for (frame, raw) in block.iter_mut().zip(bytes[..count * 8].chunks_exact(8)) {
                    *frame = [
                        f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                        f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
                    ];
                }
                amplify(&mut block[..count], gain);
                let began = Instant::now();
                let went = writer.push(&block[..count]);
                encoding += began.elapsed();
                went?;
                left -= count as Frames;
                pacer.wrote(count as Frames, Duration::ZERO);

                if pacer.stopped() {
                    return Err(io::Error::other(STOPPED));
                }
            }
        }
    }
    pacer.spent_encoding(encoding);
    pacer.spent_on_files(reading);
    timed_on_files(pacer, || writer.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Command, Edge, Fade, Outcome};
    use crate::source::Source;
    use std::sync::Arc;

    fn song() -> Project {
        let mut p = Project::new(48_000);

        for (name, level) in [("Lead: vox", 0.25f32), ("Beat", 0.5), ("Lead: vox", 0.125)] {
            let Ok(Outcome::Track(track)) = p.apply(Command::AddTrack { name: name.into() }) else {
                panic!("no track")
            };
            let source = Arc::new(Source::from_frames(name, vec![[level, -level]; 40_000]));
            let Ok(Outcome::Clip(clip)) = p.apply(Command::AddClip { track, source, start: 1000 }) else {
                panic!("no clip")
            };
            p.apply(Command::SetClipFade { clip, edge: Edge::In, fade: Fade { len: 500, curve: 0.0 } }).unwrap();
        }
        p.apply(Command::SetTrackMuted { track: p.tracks[2].id, muted: true }).unwrap();
        p.apply(Command::SetMasterGain(0.5)).unwrap();
        p
    }

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("loupe-export-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    fn heard(project: &Project) -> Vec<[f32; 2]> {
        let mut out = vec![[0.0; 2]; project.length() as usize];
        crate::render::render(project, 0, &mut out);
        out
    }

    fn plan_for(folder: &Path) -> ExportPlan {
        ExportPlan {
            folder: folder.to_path_buf(),
            name: "Song".into(),
            split: false,
            range: None,
            project_file: String::new(),
            format: Format::WavFloat,
            dither: false,
            normalise: Normalise::Off,
        }
    }

    fn tone_song(level: f32, seconds: u32) -> Project {
        let mut p = Project::new(48_000);

        for (name, hz) in [("Low", 220.0f32), ("High", 1_000.0)] {
            let Ok(Outcome::Track(track)) = p.apply(Command::AddTrack { name: name.into() }) else {
                panic!("no track")
            };
            let frames = (0..48_000 * seconds)
                .map(|i| {
                    let s = level * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin();
                    [s, s]
                })
                .collect();
            let source = Arc::new(Source::from_frames(name, frames));
            p.apply(Command::AddClip { track, source, start: 0 }).unwrap();
        }
        p
    }

    fn measured(path: &Path) -> Levels {
        let read = Source::load(path, 48_000).unwrap();
        let mut meter = Meter::new();
        meter.prepare(48_000.0);
        let mut audio = read.frames;
        meter.process(&mut audio);
        levels_of(&mut meter, 48_000)
    }

    struct Ruinous {
        runs: usize,
    }

    impl crate::render::Chains for Ruinous {
        fn process_monitor(&mut self, audio: &mut [[f32; 2]]) {
            self.runs += 1;
            audio.fill([1.0; 2]);
        }
    }

    #[test]
    fn an_export_never_touches_the_monitoring_chain() {
        let mut project = song();
        project
            .apply(Command::AddMonitorFx(crate::model::Fx {
                mix: 1.0,
                path: PathBuf::from("rvox.vst3"),
                index: 0,
                name: "RVox".into(),
                bypassed: false,
                state: Vec::new(),
                record: false,
            }))
            .unwrap();
        let folder = scratch("monitorfx");
        let plan = plan_for(&folder);
        let mut racks = Ruinous { runs: 0 };
        export_through(&project, &plan, &|_| true, Some(&mut racks)).unwrap();
        let read = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        assert_eq!(racks.runs, 0, "the export ran the monitoring chain");
        assert_eq!(read.frames, heard(&project), "the monitoring chain leaked into the export");
        fs::remove_dir_all(folder).unwrap();
    }

    const ECHO_AFTER: usize = 6_000;

    struct Echo {
        held: Vec<[f32; 2]>,
        at: usize,
    }

    impl Echo {
        fn new() -> Self {
            Self { held: vec![[0.0; 2]; ECHO_AFTER], at: 0 }
        }
    }

    impl crate::render::Chains for Echo {
        fn process(&mut self, _track: crate::model::TrackId, audio: &mut [[f32; 2]]) {
            for frame in audio.iter_mut() {
                let back = self.held[self.at];
                self.held[self.at] = *frame;
                self.at = (self.at + 1) % ECHO_AFTER;
                frame[0] += back[0] * 0.5;
                frame[1] += back[1] * 0.5;
            }
        }
    }

    fn a_shout_near_the_end(frames: usize, shout_at: usize) -> Project {
        let mut project = Project::new(48_000);
        let Ok(Outcome::Track(track)) = project.apply(Command::AddTrack { name: "Vox".into() }) else { panic!("no track") };
        let mut audio = vec![[0.0f32; 2]; frames];
        audio[shout_at] = [0.8, 0.8];
        project.apply(Command::AddClip { track, source: Arc::new(Source::from_frames("shout", audio)), start: 0 }).unwrap();
        project
            .apply(Command::AddFx {
                track,
                fx: crate::model::Fx { mix: 1.0, path: PathBuf::from("delay.vst3"), index: 0, name: "Delay".into(), bypassed: false, state: Vec::new(), record: false },
            })
            .unwrap();
        project
    }

    #[test]
    fn a_whole_song_export_lets_the_delay_ring_out_past_the_last_clip() {
        let project = a_shout_near_the_end(20_000, 18_000);
        let folder = scratch("ring-out");
        export_through(&project, &plan_for(&folder), &|_| true, Some(&mut Echo::new())).unwrap();
        let read = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        let echo = 18_000 + ECHO_AFTER;
        assert!(read.frames.len() > echo, "the file stops at frame {} with the song, before the echo at {echo}", read.frames.len());
        assert!((read.frames[echo][0] - 0.4).abs() < 1e-6, "the echo read {:?}", read.frames[echo]);
        assert!(read.frames.len() < echo + 2 * BLOCK, "the file ran on {} frames past the echo", read.frames.len() - echo);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_range_export_stops_where_the_range_does() {
        let project = a_shout_near_the_end(20_000, 18_000);
        let folder = scratch("range-no-tail");
        let plan = ExportPlan { range: Some((0, 20_000)), ..plan_for(&folder) };
        export_through(&project, &plan, &|_| true, Some(&mut Echo::new())).unwrap();
        let read = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        assert_eq!(read.frames.len(), 20_000);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn stems_ring_out_as_long_as_the_mix_does() {
        let project = a_shout_near_the_end(20_000, 18_000);
        let folder = scratch("ring-out-stems");
        let plan = ExportPlan { split: true, ..plan_for(&folder) };
        export_through(&project, &plan, &|_| true, Some(&mut Echo::new())).unwrap();
        let mix = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        let stem = Source::load(&folder.join(STEMS_FOLDER).join("Vox.wav"), 48_000).unwrap();
        assert_eq!(stem.frames.len(), mix.frames.len());
        assert!(stem.frames[18_000 + ECHO_AFTER][0] > 0.1, "the stem lost the echo");
        fs::remove_dir_all(folder).unwrap();
    }

    const MASTER_LOOKAHEAD: usize = 300;

    struct Lookahead {
        held: Vec<[f32; 2]>,
        at: usize,
    }

    impl crate::render::Chains for Lookahead {
        fn process(&mut self, _track: crate::model::TrackId, _audio: &mut [[f32; 2]]) {}

        fn process_master(&mut self, audio: &mut [[f32; 2]]) {
            for frame in audio.iter_mut() {
                let out = self.held[self.at];
                self.held[self.at] = *frame;
                self.at = (self.at + 1) % MASTER_LOOKAHEAD;
                *frame = out;
            }
        }

        fn master_latency(&self) -> usize {
            MASTER_LOOKAHEAD
        }
    }

    #[test]
    fn a_master_limiter_with_lookahead_does_not_push_the_export_late() {
        let project = a_shout_near_the_end(20_000, 1_000);
        let folder = scratch("master-lookahead");
        let mut racks = Lookahead { held: vec![[0.0; 2]; MASTER_LOOKAHEAD], at: 0 };
        let plan = ExportPlan { range: Some((0, 20_000)), ..plan_for(&folder) };
        export_through(&project, &plan, &|_| true, Some(&mut racks)).unwrap();
        let read = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        let loudest = read.frames.iter().position(|frame| frame[0] > 0.5);
        assert_eq!(loudest, Some(1_000), "the shout landed {:?} frames late", loudest.map(|at| at as i64 - 1_000));
        assert_eq!(read.frames.len(), 20_000);
        fs::remove_dir_all(folder).unwrap();
    }

    fn swept(target: impl Fn(crate::model::TrackId, crate::model::TrackId) -> crate::envelope::Target, from: f32, to: f32) -> Project {
        use crate::envelope::{Point, Shape};
        let mut project = Project::new(48_000);
        let Ok(Outcome::Track(vox)) = project.apply(Command::AddTrack { name: "Vox".into() }) else { panic!("no track") };
        let Ok(Outcome::Track(room)) = project.apply(Command::AddTrack { name: "Room".into() }) else { panic!("no track") };
        project.apply(Command::AddClip { track: vox, source: Arc::new(Source::from_frames("held", vec![[0.5, 0.5]; 48_000])), start: 0 }).unwrap();
        project.apply(Command::AddSend { from: vox, to: room }).unwrap();
        let target = target(vox, room);
        project.apply(Command::AddEnvelope { target }).unwrap();
        project.apply(Command::ClearPoints { target, from: 0, to: Frames::MAX }).unwrap();
        project.apply(Command::PutPoint { target, point: Point { at: 0, value: from, shape: Shape::Linear } }).unwrap();
        project.apply(Command::PutPoint { target, point: Point { at: 48_000, value: to, shape: Shape::Linear } }).unwrap();
        project
    }

    fn played_in_small_blocks(project: &Project) -> Vec<[f32; 2]> {
        let mut heard = vec![[0.0f32; 2]; project.length() as usize];
        let mut scratch = crate::render::Mixdown::default();

        for (at, block) in heard.chunks_mut(256).enumerate() {
            crate::render::render_through(project, (at * 256) as Frames, block, &mut scratch, None);
        }
        heard
    }

    fn furthest_apart(one: &[[f32; 2]], other: &[[f32; 2]]) -> (usize, f32) {
        one.iter().zip(other).enumerate().fold((0, 0.0f32), |(at, most), (here, (a, b))| {
            let apart = (a[0] - b[0]).abs().max((a[1] - b[1]).abs());

            if apart > most { (here, apart) } else { (at, most) }
        })
    }

    #[test]
    fn pan_and_send_automation_export_as_smoothly_as_they_play() {
        let pan = swept(|vox, _| crate::envelope::Target::TrackPan(vox), -1.0, 1.0);
        let send = swept(|vox, room| crate::envelope::Target::SendGain { from: vox, to: room }, 0.0, 1.0);

        for (what, project) in [("pan", pan), ("send", send)] {
            let folder = scratch(&format!("smooth-{what}"));
            export(&project, &plan_for(&folder), &|_| true).unwrap();
            let written = Source::load(&folder.join("Song.wav"), 48_000).unwrap().frames;
            let (at, apart) = furthest_apart(&written, &played_in_small_blocks(&project));
            assert!(apart < 0.01, "{what}: the export is {apart} away from playback at frame {at}, it moves in steps");
            fs::remove_dir_all(folder).unwrap();
        }
    }

    struct KnobWatcher {
        turned_to: Vec<f32>,
    }

    impl crate::render::Chains for KnobWatcher {
        fn process(&mut self, _track: crate::model::TrackId, _audio: &mut [[f32; 2]]) {}

        fn automate(&mut self, _track: crate::model::TrackId, _slot: usize, _knob: usize, value: f32) {
            self.turned_to.push(value);
        }
    }

    #[test]
    fn plugin_knob_automation_moves_as_often_in_an_export_as_in_playback() {
        let mut project = a_shout_near_the_end(48_000, 100);
        let track = project.tracks[0].id;
        let target = crate::envelope::Target::TrackFx { track, slot: 0, knob: 0 };
        project.apply(Command::AddEnvelope { target }).unwrap();
        project.apply(Command::ClearPoints { target, from: 0, to: Frames::MAX }).unwrap();

        for (at, value) in [(0, 0.0), (48_000, 1.0)] {
            project.apply(Command::PutPoint { target, point: crate::envelope::Point { at, value, shape: crate::envelope::Shape::Linear } }).unwrap();
        }
        let folder = scratch("knob-steps");
        let mut racks = KnobWatcher { turned_to: Vec::new() };
        let plan = ExportPlan { range: Some((0, 48_000)), ..plan_for(&folder) };
        export_through(&project, &plan, &|_| true, Some(&mut racks)).unwrap();
        let biggest_step = racks.turned_to.windows(2).map(|pair| pair[1] - pair[0]).fold(0.0f32, f32::max);
        assert!(
            biggest_step <= 1_024.0 / 48_000.0,
            "the knob jumped {biggest_step} at a time ({} turns in a second), playback moves it every block of a few hundred frames",
            racks.turned_to.len()
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_exported_mix_is_exactly_what_plays() {
        let project = song();
        let folder = scratch("mix");
        let plan = ExportPlan { project_file: "saved".into(), ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let read = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        assert_eq!(read.frames, heard(&project));
        assert_eq!(fs::read_to_string(folder.join("Song.lp")).unwrap(), "saved");
        assert!(!folder.join(STEMS_FOLDER).exists());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn stems_line_up_from_the_start_and_add_up_to_the_mix_before_the_master() {
        let project = song();
        let folder = scratch("split");
        let plan =
            ExportPlan { split: true, ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let stems = folder.join(STEMS_FOLDER);
        let vox = Source::load(&stems.join("Lead vox.wav"), 48_000).unwrap();
        let beat = Source::load(&stems.join("Beat.wav"), 48_000).unwrap();
        assert!(!stems.join("Lead vox 2.wav").exists(), "a muted track is left out");
        assert_eq!(vox.frames.len() as u64, project.length());
        assert_eq!(beat.frames.len() as u64, project.length());
        assert_eq!(vox.frames[999], [0.0, 0.0]);
        assert_eq!(vox.frames[1500], [0.25, -0.25]);
        let mut unmastered = project.clone();
        unmastered.apply(Command::SetMasterGain(1.0)).unwrap();
        let summed: Vec<[f32; 2]> =
            vox.frames.iter().zip(&beat.frames).map(|(a, b)| [a[0] + b[0], a[1] + b[1]]).collect();
        assert_eq!(summed, heard(&unmastered));
        fs::remove_dir_all(folder).unwrap();
    }

    fn shares(stages: &[Stage], nanoseconds_a_unit: f64) -> Vec<f64> {
        let each: Vec<f64> = stages.iter().map(|stage| stage.nanoseconds(stage.frames, nanoseconds_a_unit, 1.0)).collect();
        let whole: f64 = each.iter().sum();
        each.into_iter().map(|part| part / whole).collect()
    }

    #[test]
    fn each_stage_of_an_export_is_weighted_by_what_it_costs() {
        let project = song();
        let span = project.length();
        let folder = scratch("weights");
        let plain_stages = stages_of(&project, &ExportPlan { format: Format::Mp3Cbr320, ..plan_for(&folder) }, span, &[], true);
        assert_eq!(plain_stages.len(), 1);
        assert_eq!(plain_stages[0].other_nanoseconds_a_frame, Format::Mp3Cbr320.nanoseconds_a_frame());
        assert_eq!(plain_stages[0].render_units, render_units(&project));

        let normalising = ExportPlan { format: Format::Mp3Cbr320, normalise: Normalise::Loudness(-14.0), ..plan_for(&folder) };
        let two = stages_of(&project, &normalising, span, &[], true);
        assert_eq!(two.len(), 2, "measuring renders once and writes once");
        assert_eq!(two[0].other_nanoseconds_a_frame, METER_NANOSECONDS_A_FRAME);
        assert_eq!(two[1].render_units, 0.0, "the second pass renders nothing");
        assert_eq!(two[1].other_nanoseconds_a_frame, Format::Mp3Cbr320.nanoseconds_a_frame());
        let measured = shares(&two, RENDER_NANOSECONDS_A_UNIT)[0];
        assert!(measured < 0.3, "metering an MP3 export is cheap next to encoding it, got {measured}");

        let spilt = stages_of(&project, &normalising, span, &[], false);
        assert!(spilt[0].other_nanoseconds_a_frame > two[0].other_nanoseconds_a_frame, "a spilt mixdown costs a write");
        assert!(spilt[1].other_nanoseconds_a_frame > two[1].other_nanoseconds_a_frame, "and a read back");

        let stems: Vec<&Track> = project.tracks.iter().filter(|track| !track.muted).collect();
        let split = stages_of(&project, &ExportPlan { split: true, ..normalising }, span, &stems, true);
        assert_eq!(split.len(), 3, "every stem comes out of one more render");
        assert_eq!(split[2].render_units, split[0].render_units, "the stems render the whole graph once");
        assert_eq!(split[2].other_nanoseconds_a_frame, Format::Mp3Cbr320.nanoseconds_a_frame() * stems.len() as f64);
        let whole: f64 = shares(&split, RENDER_NANOSECONDS_A_UNIT).iter().sum();
        assert!((whole - 1.0).abs() < 1e-9);
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn plugins_count_towards_what_a_render_costs() {
        let mut project = song();
        let bare = render_units(&project);
        project.tracks[0].fx.push(crate::model::Fx {
            mix: 1.0,
            path: "a.vst3".into(),
            index: 0,
            name: "A".into(),
            bypassed: false,
            state: Vec::new(),
            record: false,
        });
        assert!(render_units(&project) > bare, "a plugin is work the bar should know about");
    }

    #[cfg(target_os = "linux")]
    fn worked_on_this_thread() -> Duration {
        use std::os::raw::{c_int, c_long};
        #[repr(C)]
        struct Timespec {
            seconds: c_long,
            nanoseconds: c_long,
        }
        extern "C" {
            fn clock_gettime(clock: c_int, now: *mut Timespec) -> c_int;
        }
        const THIS_THREADS_CPU_TIME: c_int = 3;
        let mut now = Timespec { seconds: 0, nanoseconds: 0 };
        assert_eq!(unsafe { clock_gettime(THIS_THREADS_CPU_TIME, &mut now) }, 0);
        Duration::new(now.seconds as u64, now.nanoseconds as u32)
    }

    #[cfg(not(target_os = "linux"))]
    fn worked_on_this_thread() -> Duration {
        static SINCE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        SINCE.get_or_init(Instant::now).elapsed()
    }

    #[test]
    fn the_bar_does_not_leap_through_the_cheap_half_of_a_normalised_export() {
        let project = tone_song(0.05, 4);
        let folder = scratch("pace");
        let plan = ExportPlan { format: Format::Mp3Cbr320, normalise: Normalise::Loudness(-14.0), ..plan_for(&folder) };
        let seen = std::cell::RefCell::new(Vec::new());
        let began = Instant::now();
        let worked_before = worked_on_this_thread();
        let only_while_working = || began + worked_on_this_thread().saturating_sub(worked_before);
        export_timed_by(&project, &plan, &|going| { seen.borrow_mut().push(going.done); true }, None, &only_while_working).unwrap();
        let seen = seen.into_inner();
        let rendered = project.length() as usize / BLOCK;
        let after_the_render = seen[rendered.saturating_sub(1)];
        assert!(after_the_render < 0.45, "rendering is not half the work of an MP3 export, got {after_the_render}");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_timing_summary_splits_the_plugins_out_of_the_render_and_names_every_part() {
        let project = song();
        let folder = scratch("timing");
        let plan = ExportPlan { normalise: Normalise::Loudness(-14.0), ..plan_for(&folder) };
        let span = project.length();
        let quiet = |_: Going| true;
        let mut pacer = Pacer::new(&quiet, stages_of(&project, &plan, span, &[], true));
        pacer.timing.wanted = true;
        pacer.spent_rendering(Duration::from_millis(100), 60_000_000);
        pacer.spent_rendering(Duration::from_millis(100), 130_000_000);
        pacer.spent_metering(Duration::from_millis(10));
        pacer.spent_encoding(Duration::from_millis(5));
        pacer.spent_on_files(Duration::from_millis(1));
        pacer.saw_the_plugins(crate::render::PluginSpending {
            nanoseconds: 130_000_000,
            slowest_nanoseconds: 0,
            running: 7,
            held_back: 3,
            waves: 4,
            tracks_in_waves: 8,
            at_once: 2,
            late_replies: 0,
        });
        pacer.wrote(span, Duration::ZERO);
        pacer.finished_a_stage();
        let told = pacer.summary(&project, span, project.rate);
        assert!(told.contains("plugins         0.130 s"), "{told}");
        assert!(told.contains("render          0.070 s"), "{told}");
        assert!(told.contains("meter           0.010 s"), "{told}");
        assert!(told.contains("encode          0.005 s"), "{told}");
        assert!(told.contains("files           0.001 s"), "{told}");
        assert!(told.contains("7 running, 3 held back"), "{told}");
        assert!(told.contains("waves      4 of 2.0 tracks on average, up to 2 at once"), "{told}");
        assert!(told.contains("render and measure"), "{told}");
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn progress_only_climbs_and_ends_complete() {
        let project = song();
        let folder = scratch("progress");
        let plan =
            ExportPlan { split: true, ..plan_for(&folder) };
        let seen = std::cell::RefCell::new(Vec::new());
        export(&project, &plan, &|going| { seen.borrow_mut().push(going.done); true }).unwrap();
        let seen = seen.into_inner();
        assert!(seen.len() >= 3, "one report per file at least");
        assert!(seen.windows(2).all(|pair| pair[1] >= pair[0]));
        assert_eq!(seen.last(), Some(&1.0));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_range_exports_only_that_part() {
        let project = song();
        let folder = scratch("range");
        let plan = ExportPlan { range: Some((1500, 2500)), ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let read = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        assert_eq!(read.frames, heard(&project)[1500..2500]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn each_export_gets_the_next_version_folder() {
        let exports = scratch("versions");
        assert_eq!(next_version_folder(&exports), exports.join("V1"));
        fs::create_dir_all(exports.join("V1")).unwrap();
        fs::create_dir_all(exports.join("V7")).unwrap();
        fs::create_dir_all(exports.join("Vocals")).unwrap();
        assert_eq!(next_version_folder(&exports), exports.join("V8"));
        fs::remove_dir_all(exports).unwrap();
    }

    #[test]
    fn peak_normalising_moves_the_true_peak_to_the_target() {
        let gain = Normalise::Peak(-1.0).gain(Levels { loudness: -20.0, true_peak: -6.0 });
        assert_eq!(gain.decibels, 5.0);
        let gain = Normalise::Peak(-0.1).gain(Levels { loudness: -8.0, true_peak: 1.5 });
        assert!((gain.decibels + 1.6).abs() < 1e-6);
    }

    #[test]
    fn loudness_normalising_stops_at_the_true_peak_ceiling_and_says_so() {
        let fits = Normalise::Loudness(-14.0).gain(Levels { loudness: -20.0, true_peak: -10.0 });
        assert_eq!(fits.decibels, 6.0);
        assert!(fits.note.as_deref().unwrap().starts_with("Normalised to -14 LUFS (+6.0 dB)"), "{:?}", fits.note);
        let capped = Normalise::Loudness(-14.0).gain(Levels { loudness: -20.0, true_peak: -3.0 });
        assert_eq!(capped.decibels, 2.0);
        let note = capped.note.unwrap();
        assert!(note.starts_with("Reached -18.0 LUFS, not -14"), "{note}");
        assert!(note.contains("-1 dBTP"), "{note}");
        let quieter = Normalise::Loudness(-14.0).gain(Levels { loudness: -9.0, true_peak: -0.2 });
        assert_eq!(quieter.decibels, -5.0);
    }

    #[test]
    fn silence_and_off_are_left_alone() {
        assert_eq!(Normalise::Off.gain(Levels { loudness: -20.0, true_peak: -3.0 }), Gain { decibels: 0.0, note: None });
        let silent = Normalise::Loudness(-14.0).gain(Levels { loudness: SILENT_LUFS, true_peak: SILENT_LUFS });
        assert_eq!(silent.decibels, 0.0);
        assert!(silent.note.unwrap().contains("silent"));
    }

    #[test]
    fn normalise_settings_round_trip_and_refuse_nonsense() {
        for choice in [Normalise::Off, Normalise::Peak(-0.1), Normalise::Peak(-1.0), Normalise::Loudness(-14.0), Normalise::Loudness(-23.0)] {
            assert_eq!(Normalise::from_key(&choice.key()), Some(choice));
        }

        for bad in ["", "peak", "peak 3", "lufs -100", "lufs x", "loud -14", "peak NaN"] {
            assert_eq!(Normalise::from_key(bad), None, "{bad} was accepted");
        }
    }

    #[test]
    fn a_loudness_target_is_met_in_the_written_file() {
        let project = tone_song(0.05, 6);
        let folder = scratch("lufs");
        let plan = ExportPlan { normalise: Normalise::Loudness(-14.0), format: Format::Wav24, dither: true, ..plan_for(&folder) };
        let note = export(&project, &plan, &|_| true).unwrap().unwrap();
        assert!(note.starts_with("Normalised to -14 LUFS"), "{note}");
        let levels = measured(&folder.join("Song.wav"));
        assert!((levels.loudness + 14.0).abs() < 0.1, "{levels:?}");
        assert!(!folder.join(format!("Song.{MEASURING}")).exists(), "the measuring file is cleaned up");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_peak_target_is_met_in_the_written_file() {
        let project = tone_song(0.05, 3);
        let folder = scratch("peak");
        let plan = ExportPlan { normalise: Normalise::Peak(-1.0), format: Format::Flac16, dither: true, ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let levels = measured(&folder.join("Song.flac"));
        assert!((levels.true_peak + 1.0).abs() < 0.1, "{levels:?}");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_loudness_target_beyond_the_peak_ceiling_keeps_the_peak_safe() {
        let project = tone_song(0.05, 3);
        let folder = scratch("ceiling");
        let plan = ExportPlan { normalise: Normalise::Loudness(0.0), ..plan_for(&folder) };
        let note = export(&project, &plan, &|_| true).unwrap().unwrap();
        assert!(note.starts_with("Reached "), "{note}");
        let levels = measured(&folder.join("Song.wav"));
        assert!((levels.true_peak - TRUE_PEAK_CEILING).abs() < 0.1, "{levels:?}");
        assert!(levels.loudness < -1.0, "{levels:?}");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn normalised_stems_take_the_same_gain_so_they_still_add_up_to_the_mix() {
        let project = tone_song(0.05, 2);
        let folder = scratch("stems");
        let plan = ExportPlan { split: true, normalise: Normalise::Peak(-3.0), ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let mix = Source::load(&folder.join("Song.wav"), 48_000).unwrap();
        let low = Source::load(&folder.join(STEMS_FOLDER).join("Low.wav"), 48_000).unwrap();
        let high = Source::load(&folder.join(STEMS_FOLDER).join("High.wav"), 48_000).unwrap();
        let worst = mix
            .frames
            .iter()
            .zip(low.frames.iter().zip(&high.frames))
            .map(|(m, (a, b))| (m[0] - a[0] - b[0]).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-5, "stems are {worst} away from the mix");
        assert!(rms_of(&mix.frames) > 0.1, "the mix was turned up");
        fs::remove_dir_all(folder).unwrap();
    }

    fn rms_of(audio: &[[f32; 2]]) -> f32 {
        (audio.iter().map(|f| f[0] * f[0]).sum::<f32>() / audio.len() as f32).sqrt()
    }

    #[test]
    fn stems_follow_the_chosen_format() {
        let project = song();
        let folder = scratch("stem-format");
        let plan = ExportPlan { split: true, format: Format::Mp3Cbr320, ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        assert!(folder.join("Song.mp3").exists());
        assert!(folder.join(STEMS_FOLDER).join("Beat.mp3").exists());
        assert!(folder.join(STEMS_FOLDER).join("Lead vox.mp3").exists());
        assert!(!folder.join("Song.wav").exists());
        fs::remove_dir_all(folder).unwrap();
    }

    fn bussed() -> Project {
        let mut p = Project::new(48_000);
        let mut made = Vec::new();

        for name in ["Vox Chain", "Vox 1", "Vox Reverb"] {
            let Ok(Outcome::Track(track)) = p.apply(Command::AddTrack { name: name.into() }) else {
                panic!("no track")
            };
            made.push(track);
        }
        let source = Arc::new(Source::from_frames("vox", vec![[0.4f32, 0.4]; 40_000]));
        p.apply(Command::AddClip { track: made[1], source, start: 0 }).unwrap();
        p.apply(Command::SetTrackParent { track: made[1], parent: Some(made[0]) }).unwrap();
        p.apply(Command::AddSend { from: made[1], to: made[2] }).unwrap();
        p.apply(Command::SetSendGain { from: made[1], to: made[2], gain: 0.25 }).unwrap();
        p
    }

    #[test]
    fn a_bus_stem_holds_what_its_children_feed_it() {
        let project = bussed();
        let folder = scratch("bus-stems");
        let plan = ExportPlan { split: true, ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let stems = folder.join(STEMS_FOLDER);
        let chain = Source::load(&stems.join("Vox Chain.wav"), 48_000).unwrap();
        let vox = Source::load(&stems.join("Vox 1.wav"), 48_000).unwrap();
        assert_eq!(chain.frames.len() as u64, project.length());
        assert!((chain.frames[1000][0] - 0.4).abs() < 1e-6, "the bus stem holds {:?}", chain.frames[1000]);
        assert!((vox.frames[1000][0] - 0.4).abs() < 1e-6, "{:?}", vox.frames[1000]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_send_into_a_bus_lands_in_that_bus_stem() {
        let project = bussed();
        let folder = scratch("send-stems");
        let plan = ExportPlan { split: true, ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let reverb = Source::load(&folder.join(STEMS_FOLDER).join("Vox Reverb.wav"), 48_000).unwrap();
        assert!((reverb.frames[1000][0] - 0.1).abs() < 1e-6, "the send stem holds {:?}", reverb.frames[1000]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_stem_carries_its_own_chain_gain_and_pan() {
        let mut project = bussed();
        let vox = project.tracks[1].id;
        project.apply(Command::SetTrackGain { track: vox, gain: 0.5 }).unwrap();
        project.apply(Command::SetTrackPan { track: vox, pan: -1.0 }).unwrap();
        let folder = scratch("stem-fader");
        let plan = ExportPlan { split: true, ..plan_for(&folder) };
        export(&project, &plan, &|_| true).unwrap();
        let stems = folder.join(STEMS_FOLDER);
        let heard = Source::load(&stems.join("Vox 1.wav"), 48_000).unwrap();
        let (left, right) = crate::render::pan_gains(-1.0);
        assert!((heard.frames[1000][0] - 0.2 * left).abs() < 1e-6, "{:?}", heard.frames[1000]);
        assert!((heard.frames[1000][1] - 0.2 * right).abs() < 1e-6, "{:?}", heard.frames[1000]);
        let chain = Source::load(&stems.join("Vox Chain.wav"), 48_000).unwrap();
        assert!((chain.frames[1000][0] - 0.2 * left).abs() < 1e-6, "the fader reached the bus {:?}", chain.frames[1000]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn splitting_leaves_the_mixdown_alone() {
        let project = bussed();
        let plain = scratch("mix-plain");
        export(&project, &plan_for(&plain), &|_| true).unwrap();
        let split = scratch("mix-split");
        export(&project, &ExportPlan { split: true, ..plan_for(&split) }, &|_| true).unwrap();
        let one = Source::load(&plain.join("Song.wav"), 48_000).unwrap();
        let two = Source::load(&split.join("Song.wav"), 48_000).unwrap();
        assert_eq!(one.frames, two.frames);
        assert_eq!(one.frames, heard(&project));
        fs::remove_dir_all(plain).unwrap();
        fs::remove_dir_all(split).unwrap();
    }
}
