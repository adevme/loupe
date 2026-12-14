mod blame;
mod channel;
mod waking;
mod window;

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use loupe_plugins::blend::Dry;
use loupe_plugins::wire::{next_line, read_block, write_block, Ask, Link, Region, Reply, Song};
use loupe_plugins::{clap, lv2, vst3};

#[cfg(windows)]
mod com {
    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut core::ffi::c_void, model: u32) -> i32;
        fn CoUninitialize();
        fn OleInitialize(reserved: *mut core::ffi::c_void) -> i32;
    }

    pub fn start() {
        let model = match std::env::var("LOUPE_COM").as_deref() {
            Ok("mta") => 0x0,
            _ => 0x2,
        };
        unsafe {
            CoInitializeEx(std::ptr::null_mut(), model);
            OleInitialize(std::ptr::null_mut());
        }
    }

    pub fn stop() {
        unsafe {
            CoUninitialize();
        }
    }
}

#[cfg(not(windows))]
mod com {
    pub fn start() {}
    pub fn stop() {}
}

enum Open {
    Vst3(vst3::Effect),
    #[cfg(target_os = "macos")]
    Au(loupe_plugins::au::Effect),
    Clap(clap::Effect),
    Lv2(lv2::Effect),
}

impl Open {
    fn process_with(&mut self, audio: &mut [[f32; 2]], side: &[[f32; 2]]) {
        match self {
            Open::Vst3(effect) => effect.process_with(audio, side),
            Open::Clap(effect) => effect.process_with(audio, side),
            Open::Lv2(effect) => effect.process_with(audio, side),
            #[cfg(target_os = "macos")]
            Open::Au(effect) => effect.process(audio),
        }
    }

    fn process_at(&mut self, audio: &mut [[f32; 2]], side: &[[f32; 2]], at: Option<i64>) {
        match (self, at) {
            (Open::Vst3(effect), Some(at)) => effect.process_at(audio, side, at),
            (open, _) => open.process_with(audio, side),
        }
    }

    fn is_ara(&self) -> bool {
        matches!(self, Open::Vst3(effect) if effect.is_ara())
    }

    fn has_a_window(&self) -> bool {
        matches!(self, Open::Vst3(_))
    }

    fn told_the_time(&mut self, song: Song) {
        if let Open::Vst3(effect) = self {
            effect.told_the_time(song);
        }
    }

    fn idle(&self) {
        if let Open::Vst3(effect) = self {
            effect.idle();
        }
    }

    fn place(&mut self, region: &Region) -> Result<(), String> {
        match self {
            Open::Vst3(effect) => effect.place(region),
            _ => Err("only VST3 plugins can follow a clip with ARA".into()),
        }
    }

    fn settings(&mut self) -> Result<Vec<u8>, String> {
        match self {
            Open::Vst3(effect) => effect.settings(),
            other => other.save(),
        }
    }

    fn save(&mut self) -> Result<Vec<u8>, String> {
        match self {
            Open::Vst3(effect) => effect.save(),
            Open::Clap(effect) => effect.save(),
            Open::Lv2(effect) => effect.save(),
            #[cfg(target_os = "macos")]
            Open::Au(effect) => effect.save(),
        }
    }

    fn knobs(&mut self) -> Vec<String> {
        match self {
            Open::Vst3(effect) => effect.knobs(),
            Open::Clap(effect) => effect.knobs(),
            Open::Lv2(_) => Vec::new(),
            #[cfg(target_os = "macos")]
            Open::Au(_) => Vec::new(),
        }
    }

    fn readings(&mut self) -> Vec<loupe_plugins::wire::Reading> {
        match self {
            Open::Vst3(effect) => effect.readings(),
            Open::Clap(effect) => effect.readings(),
            Open::Lv2(_) => Vec::new(),
            #[cfg(target_os = "macos")]
            Open::Au(_) => Vec::new(),
        }
    }

    fn from_text(&mut self, knob: usize, text: &str) -> Option<f32> {
        match self {
            Open::Vst3(effect) => effect.from_text(knob, text),
            Open::Clap(effect) => effect.from_text(knob, text),
            Open::Lv2(_) => None,
            #[cfg(target_os = "macos")]
            Open::Au(_) => None,
        }
    }

    fn turn(&mut self, knob: usize, value: f32) {
        match self {
            Open::Clap(effect) => effect.turn(knob, value),
            Open::Vst3(effect) => effect.turn(knob, value),
            Open::Lv2(effect) => effect.turn(knob, value),
            #[cfg(target_os = "macos")]
            Open::Au(_) => {}
        }
    }

    fn latency(&self) -> usize {
        match self {
            Open::Vst3(effect) => effect.latency(),
            Open::Clap(effect) => effect.latency(),
            Open::Lv2(effect) => effect.latency(),
            #[cfg(target_os = "macos")]
            Open::Au(_) => 0,
        }
    }

    fn restore(&mut self, state: &[u8]) -> Result<(), String> {
        match self {
            Open::Vst3(effect) => effect.restore(state),
            Open::Clap(effect) => effect.restore(state),
            Open::Lv2(effect) => effect.restore(state),
            #[cfg(target_os = "macos")]
            Open::Au(effect) => effect.restore(state),
        }
    }
}

fn kind_of(path: &Path) -> &'static str {
    match path.extension().and_then(|end| end.to_str()).unwrap_or("").to_lowercase().as_str() {
        "clap" => "clap",
        "lv2" => "lv2",
        "component" => "au",
        _ => "vst3",
    }
}

fn names_in(path: &Path) -> Result<Vec<String>, String> {
    match kind_of(path) {
        "clap" => clap::Library::open(path).map(|library| library.classes().into_iter().map(|class| class.name).collect()),
        "lv2" => lv2::Library::open(path).map(|library| library.classes().into_iter().map(|class| class.name).collect()),
        "au" => au_names(),
        _ => vst3::Library::open(path).map(|library| {
            library
                .classes()
                .into_iter()
                .map(|class| if class.category == "Audio Module Class" { class.name } else { String::new() })
                .collect()
        }),
    }
}

fn open_one(path: &Path, index: usize, rate: f64, block: usize, region: Option<&Region>) -> Result<Open, String> {
    match kind_of(path) {
        "clap" => clap::Library::open(path).and_then(|library| clap::Effect::start(library, index, rate, block)).map(Open::Clap),
        "lv2" => lv2::Library::open(path).and_then(|library| lv2::Effect::start(library, index, rate, block)).map(Open::Lv2),
        "au" => au_open(path, index, rate, block),
        _ => vst3::Library::open(path).and_then(|library| vst3::Effect::start_on(library, index, rate, block, region)).map(Open::Vst3),
    }
}

enum ForMain {
    Ask(Ask, usize),
    Mumble(String),
    Done,
}

struct Seated {
    open: Open,
    name: String,
    shown_as: String,
    on_track: String,
    seat_index: i64,
    latency: usize,
    dry: Dry,
}

struct Seats {
    taken: Vec<Option<Seated>>,
    song: Song,
}

unsafe impl Send for Seats {}

impl Seats {
    fn empty() -> Self {
        Self { taken: Vec::new(), song: Song::default() }
    }

    fn at(&mut self, seat: usize) -> Option<&mut Seated> {
        self.taken.get_mut(seat)?.as_mut()
    }

    fn put(&mut self, seat: usize, seated: Seated) {
        if self.taken.len() <= seat {
            self.taken.resize_with(seat + 1, || None);
        }
        self.taken[seat] = Some(seated);
    }

    fn clear(&mut self, seat: usize) {
        if let Some(room) = self.taken.get_mut(seat) {
            *room = None;
        }
    }

    fn anyone_is_ara(&self) -> bool {
        self.taken.iter().flatten().any(|seated| seated.open.is_ara())
    }

    fn all_idle(&self) {
        for seated in self.taken.iter().flatten() {
            seated.open.idle();
        }
    }

    fn tell_the_time(&mut self, song: Song) {
        self.song = song;

        for seated in self.taken.iter_mut().flatten() {
            seated.open.told_the_time(song);
        }
    }

    fn process(&mut self, seat: usize, audio: &mut [[f32; 2]], side: &[[f32; 2]], at: Option<i64>) {
        if let Some(seated) = self.at(seat) {
            blame::working_on(seat);
            seated.open.process_at(audio, side, at);
            blame::finished();
        }
    }

    fn run(&mut self, links: &[Link], audio: &mut [[f32; 2]], side: &[[f32; 2]]) {
        for link in links {
            let Some(seated) = self.at(link.seat) else { continue };
            let blending = link.mix < 1.0;

            if blending {
                seated.dry.room_for(seated.latency, audio.len());
                seated.dry.remember(audio);
            }
            blame::working_on(link.seat);
            seated.open.process_with(audio, side);
            blame::finished();

            if blending {
                seated.dry.blend(audio, link.mix);
            }
        }
    }
}

fn hold(seats: &Mutex<Seats>) -> MutexGuard<'_, Seats> {
    seats.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Out(Mutex<Box<dyn Write + Send>>);

impl Out {
    fn open(&self) -> MutexGuard<'_, Box<dyn Write + Send>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn say(&self, reply: &Reply) {
        let _ = reply.write(&mut *self.open());
    }

    fn hand_back(&self, audio: &[[f32; 2]]) -> bool {
        let mut bytes = Vec::with_capacity(8 + audio.len() * 8);
        let _ = write_block(&mut bytes, audio);
        let mut open = self.open();
        open.write_all(&bytes).is_ok() && open.flush().is_ok()
    }

    fn flush(&self) {
        let _ = self.open().flush();
    }
}

#[derive(Default)]
struct Touches(Mutex<Watched>);

#[derive(Default)]
struct Watched {
    flag: Option<Arc<AtomicBool>>,
    left_behind: bool,
}

impl Touches {
    fn watch(&self, flag: Option<Arc<AtomicBool>>) {
        let mut held = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let same = match (&held.flag, &flag) {
            (Some(was), Some(now)) => Arc::ptr_eq(was, now),
            (None, None) => true,
            _ => false,
        };

        if same {
            return;
        }

        if held.flag.as_ref().is_some_and(|was| was.swap(false, Ordering::Relaxed)) {
            held.left_behind = true;
        }
        held.flag = flag;
    }

    fn taken(&self) -> bool {
        let mut held = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let left = std::mem::take(&mut held.left_behind);
        let now = held.flag.as_ref().is_some_and(|flag| flag.swap(false, Ordering::Relaxed));
        left || now
    }
}

const WINDOW_TICK: Duration = Duration::from_millis(8);
const IDLE_EVERY: Duration = Duration::from_millis(30);
const KNOB_WORD_EVERY: Duration = Duration::from_millis(50);

fn blocks_after(ask: &Ask) -> usize {
    match ask {
        Ask::Process => 1,
        Ask::ProcessWithSide => 2,
        Ask::ProcessAt(_) => 1,
        Ask::Chain { side, .. } => 1 + *side as usize,
        _ => 0,
    }
}

fn read_asks(to_main: Sender<ForMain>, seats: Arc<Mutex<Seats>>, out: Arc<Out>, touches: Arc<Touches>, bell: Arc<waking::Bell>) {
    waking::hurry_this_thread();
    let tell_main = |item: ForMain| {
        let sent = to_main.send(item).is_ok();
        bell.ring();
        sent
    };
    let mut input = BufReader::new(std::io::stdin());
    let mut seat = 0;
    let mut audio = Vec::new();
    let mut side = Vec::new();
    let timing_file = std::env::var_os("LOUPE_HOST_TIMING");
    let (mut blocks_timed, mut spent_ns, mut most_ns) = (0u64, 0u64, 0u64);

    while let Some(line) = next_line(&mut input) {
        let Some(ask) = Ask::read(&line) else {
            if !tell_main(ForMain::Mumble(line.trim().to_string())) {
                return;
            }
            continue;
        };
        let blocks = blocks_after(&ask);

        if blocks > 0 {
            if read_block(&mut input, &mut audio).is_err() || (blocks > 1 && read_block(&mut input, &mut side).is_err()) {
                break;
            }

            if blocks == 1 {
                side.clear();
            }
            let clock = std::time::Instant::now();
            {
                let mut held = hold(&seats);
                match &ask {
                    Ask::Chain { links, .. } => held.run(links, &mut audio, &side),
                    Ask::ProcessAt(at) => held.process(seat, &mut audio, &side, Some(*at)),
                    _ => held.process(seat, &mut audio, &side, None),
                }
            }
            let took = clock.elapsed().as_nanos() as u64;
            blocks_timed += 1;
            spent_ns += took;
            most_ns = most_ns.max(took);

            if !out.hand_back(&audio) {
                return;
            }
            continue;
        }

        if matches!(ask, Ask::Quit) {
            if let Some(path) = timing_file.as_ref() {
                if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(path) {
                    let _ = writeln!(file, "{} {blocks_timed} {spent_ns} {most_ns}", std::process::id());
                }
            }
        }
        let sent = match ask {
            Ask::Timing(song) => {
                hold(&seats).tell_the_time(song);
                true
            }
            Ask::Turn { knob, value } => {
                {
                    let mut held = hold(&seats);

                    if let Some(seated) = held.at(seat) {
                        seated.open.turn(knob, value);
                    }
                    say_if_it_moved(&mut held, seat, &out);
                }
                out.say(&Reply::Fine);
                true
            }
            Ask::Seat(to) => {
                seat = to;
                out.say(&Reply::Fine);
                true
            }
            Ask::Touched => {
                out.say(&Reply::Edited(touches.taken()));
                true
            }
            Ask::OnTrack(name, index) => {
                if let Some(seated) = hold(&seats).at(seat) {
                    seated.on_track = name;
                    seated.seat_index = index;
                }
                out.say(&Reply::Fine);
                true
            }
            Ask::Called(called) => {
                if let Some(seated) = hold(&seats).at(seat) {
                    seated.shown_as = called;
                }
                out.say(&Reply::Fine);
                true
            }
            Ask::Show => match hold(&seats).at(seat).is_some_and(|seated| seated.open.has_a_window()) {
                true => {
                    out.say(&Reply::Fine);
                    tell_main(ForMain::Ask(Ask::Show, seat))
                }
                false => {
                    out.say(&Reply::Trouble(NO_WINDOW_YET.into()));
                    true
                }
            },
            other => tell_main(ForMain::Ask(other, seat)),
        };

        if !sent {
            return;
        }
    }
    tell_main(ForMain::Done);
}

type Showing = Option<(std::rc::Rc<loupe_plugins::editor::Editor>, window::Window, usize)>;

fn main() {
    com::start();
    let (out, telling) = channel::take_stdout();
    blame::tell_on_a_crash(telling);
    let out = Arc::new(Out(Mutex::new(out)));
    let seats = Arc::new(Mutex::new(Seats::empty()));
    let touches = Arc::new(Touches::default());
    let bell = Arc::new(waking::Bell::new());
    let (to_main, came) = mpsc::channel::<ForMain>();
    {
        let (seats, out, touches, bell) = (seats.clone(), out.clone(), touches.clone(), bell.clone());
        std::thread::spawn(move || read_asks(to_main, seats, out, touches, bell));
    }

    let mut editor: Showing = None;
    let mut was_sized = (0, 0);
    let mut region: Option<Region> = None;
    let mut knob_word = std::time::Instant::now();
    let mut idled = std::time::Instant::now();
    'living: loop {
        if let Some((made, pane, seat)) = editor.as_ref() {
            let seat = *seat;
            let mut chords: Vec<Reply> = Vec::new();

            for asked in pane.pump() {
                if let Some(chord) = told_the_song(&asked) {
                    if !chords.contains(&chord) {
                        chords.push(chord);
                    }
                    continue;
                }
                let mut held = hold(&seats);
                let name = held.at(seat).map(|seated| seated.name.clone()).unwrap_or_default();
                use_preset(asked, held.at(seat).map(|seated| &mut seated.open), pane, &name);
            }

            for chord in chords {
                out.say(&chord);
            }

            if knob_word.elapsed() >= KNOB_WORD_EVERY && made.heard_an_edit() {
                knob_word = std::time::Instant::now();
                out.say(&Reply::KnobMoved);
            }

            if made.latency_moved() {
                say_if_it_moved(&mut hold(&seats), seat, &out);
            }

            if let Some((width, height)) = made.wanted_size() {
                let scale = pane.screen_scale();
                let own = made.size();
                let behind = scale > 1.01 && (width, height) == own && (width as f32) < was_sized.0 as f32 * ALREADY_SCALED;
                let (width, height) = match behind {
                    true => ((width as f32 * scale).round() as i32, (height as f32 * scale).round() as i32),
                    false => (width, height),
                };
                pane.fit_around(width, height);
                was_sized = (width, height);
            }
            let now = pane.inside();

            if now != was_sized && now.0 > 0 && now.1 > 0 && made.can_resize() {
                let settled = made.resized(now.0, now.1);
                was_sized = settled;

                if settled != now {
                    pane.fit_around(settled.0, settled.1);
                }
            }
        }

        if idled.elapsed() >= IDLE_EVERY {
            idled = std::time::Instant::now();
            hold(&seats).all_idle();
        }
        let ticking = editor.is_some() || hold(&seats).anyone_is_ara();
        let next = match came.try_recv() {
            Ok(next) => next,
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) if ticking => {
                bell.wait(WINDOW_TICK);
                continue;
            }
            Err(TryRecvError::Empty) => match came.recv() {
                Ok(next) => next,
                Err(_) => break,
            },
        };
        let (ask, seat) = match next {
            ForMain::Ask(ask, seat) => (ask, seat),
            ForMain::Mumble(line) => {
                out.say(&Reply::Trouble(format!("I did not understand {line}")));
                continue;
            }
            ForMain::Done => break,
        };
        let reply = match ask {
            Ask::Process | Ask::ProcessWithSide | Ask::ProcessAt(_) | Ask::Chain { .. } | Ask::Timing(_) | Ask::Turn { .. } | Ask::Seat(_) | Ask::Touched | Ask::OnTrack(..) | Ask::Called(_) => continue,
            Ask::Unload(gone) => {
                if editor.as_ref().is_some_and(|(_, _, held)| *held == gone) {
                    editor = None;
                }
                hold(&seats).clear(gone);
                Reply::Fine
            }
            Ask::Quit => break 'living,
            Ask::Region(wanted) => {
                let mut held = hold(&seats);
                match held.at(seat).map(|seated| &mut seated.open).filter(|effect| effect.is_ara()) {
                    Some(effect) => match effect.place(&wanted) {
                        Ok(()) => Reply::Fine,
                        Err(why) => Reply::Trouble(why),
                    },
                    None => {
                        region = Some(wanted);
                        Reply::Fine
                    }
                }
            }
            Ask::Show => {
                match show(&seats, &mut editor, seat) {
                    Ok(()) => {
                        if let Some((_, pane, _)) = editor.as_ref() {
                            was_sized = pane.inside();
                        }
                    }
                    Err(why) => out.say(&Reply::NoWindow(why)),
                }
                touches.watch(editor.as_ref().map(|(made, _, _)| made.touches()));
                continue;
            }
            Ask::Hide => {
                let shut = editor.as_ref().map(|(_, pane, seat)| {
                    pane.hide();
                    *seat
                });

                if let Some(seat) = shut {
                    say_if_it_moved(&mut hold(&seats), seat, &out);
                }
                Reply::Fine
            }
            Ask::Classes(path) => match names_in(&PathBuf::from(&path)) {
                Ok(names) => Reply::Classes(names),
                Err(why) => Reply::Trouble(why),
            },
            Ask::Load { path, index, rate, block } => {
                if editor.as_ref().is_some_and(|(_, _, held)| *held == seat) {
                    editor = None;
                }
                let name = names_in(&PathBuf::from(&path)).ok().and_then(|names| names.get(index).cloned()).unwrap_or_default();
                blame::working_on(seat);
                let made = open_one(&PathBuf::from(&path), index, rate as f64, block, region.as_ref());
                blame::finished();
                match made {
                    Ok(mut effect) => {
                        let latency = effect.latency();
                        let ara = effect.is_ara();
                        let mut held = hold(&seats);
                        effect.told_the_time(held.song);
                        held.put(seat, Seated { open: effect, name, shown_as: String::new(), on_track: String::new(), seat_index: 0, latency, dry: Dry::empty() });
                        Reply::Loaded { inputs: 2, outputs: 2, latency, ara }
                    }
                    Err(why) => Reply::Trouble(why),
                }
            }
            Ask::Knobs => match hold(&seats).at(seat) {
                Some(seated) => Reply::Knobs(seated.open.knobs()),
                None => Reply::Trouble("no plugin is open".into()),
            },
            Ask::Readings => match hold(&seats).at(seat) {
                Some(seated) => Reply::Readings(seated.open.readings()),
                None => Reply::Trouble("no plugin is open".into()),
            },
            Ask::FromText { knob, text } => match hold(&seats).at(seat).map(|seated| seated.open.from_text(knob, &text)) {
                Some(Some(value)) => Reply::Value(value),
                Some(None) => Reply::Trouble(format!("the plugin did not understand \"{text}\"")),
                None => Reply::Trouble("no plugin is open".into()),
            },
            Ask::Save => match hold(&seats).at(seat) {
                Some(seated) => match seated.open.save() {
                    Ok(state) => Reply::State(state),
                    Err(why) => Reply::Trouble(why),
                },
                None => Reply::Trouble("no plugin is open".into()),
            },
            Ask::Restore(state) => {
                let mut held = hold(&seats);
                match held.at(seat) {
                    Some(seated) => {
                        blame::working_on(seat);
                        let put = seated.open.restore(&state);
                        blame::finished();
                        match put {
                            Ok(()) => {
                                say_if_it_moved(&mut held, seat, &out);
                                Reply::Fine
                            }
                            Err(why) => Reply::Trouble(why),
                        }
                    }
                    None => Reply::Trouble("no plugin is open".into()),
                }
            }
        };
        out.say(&reply);
        touches.watch(editor.as_ref().map(|(made, _, _)| made.touches()));
    }
    touches.watch(None);
    drop(editor);
    hold(&seats).taken.clear();
    out.flush();
    com::stop();
}

const NO_WINDOW_YET: &str = "only VST3 plugins have a window so far";

enum Making {
    Made(loupe_plugins::editor::Editor),
    ToMake(vst3::EditorRecipe),
}

fn show(seats: &Mutex<Seats>, editor: &mut Showing, seat: usize) -> Result<(), String> {
    if let Some((_, pane, held)) = editor.as_ref() {
        if *held == seat {
            pane.show();
            return Ok(());
        }

        return Err("this plugin host already has a window open".into());
    }
    let (making, name, on) = {
        let mut held = hold(seats);
        let Some(seated) = held.at(seat) else {
            return Err(NO_WINDOW_YET.into());
        };
        let name = match seated.shown_as.is_empty() {
            true => seated.name.clone(),
            false => seated.shown_as.clone(),
        };
        let on = (seated.on_track.clone(), seated.seat_index);
        let making = match &mut seated.open {
            Open::Vst3(effect) if effect.is_ara() => Making::Made(effect.editor()?),
            Open::Vst3(effect) => Making::ToMake(effect.editor_recipe()),
            _ => return Err(NO_WINDOW_YET.into()),
        };
        (making, name, on)
    };
    let (name, on) = (name.as_str(), &on);
    let made = std::rc::Rc::new(match making {
        Making::Made(made) => made,
        Making::ToMake(recipe) => recipe.make()?,
    });
    let kind = loupe_plugins::editor::platform_kind();

    if !made.fits(kind) {
        return Err("this plugin has no window for this computer".into());
    }
    let (width, height) = made.size();
    let called = if name.is_empty() { "Plugin" } else { name };
    let title = if on.0.is_empty() { called.to_string() } else { format!("{} — {called}", on.0) };
    let title = title.as_str();

    let pane = window::Window::open(title, width, height, made.can_resize())?;

    if let Some(folder) = preset_folder(name) {
        pane.presets(&loupe_plugins::presets::list(&folder), None);
    }
    unsafe { made.attach(pane.inner(), kind) }?;
    let scale = pane.screen_scale();
    let aware = scale > 1.01 && made.told_its_scale(scale);

    if !on.0.is_empty() {
        made.told_its_track(&on.0, on.1);
    }
    let asked = made.size();
    let settled = scaled_to_fit(asked, if aware { 1.0 } else { scale }, pane.screen_size());

    if settled != (width, height) && settled.0 > 0 && settled.1 > 0 {
        pane.fit_around(settled.0, settled.1);
    }
    let following = std::rc::Rc::clone(&made);
    pane.follow(Box::new(move |width, height| {
        following.resized(width, height);
    }));
    pane.show();
    *editor = Some((made, pane, seat));
    Ok(())
}


const ALREADY_SCALED: f32 = 0.9;
fn scaled_to_fit(asked: (i32, i32), scale: f32, screen: (i32, i32)) -> (i32, i32) {
    if scale <= 1.01 || asked.0 <= 0 || asked.1 <= 0 {
        return asked;
    }
    let grown = ((asked.0 as f32 * scale).round() as i32, (asked.1 as f32 * scale).round() as i32);
    let room = (screen.0 as f32 * ROOM_ON_SCREEN) as i32;
    let tall = (screen.1 as f32 * ROOM_ON_SCREEN) as i32;
    match grown.0 > room || grown.1 > tall {
        true => asked,
        false => grown,
    }
}

const ROOM_ON_SCREEN: f32 = 1.0;

fn preset_folder(plugin: &str) -> Option<PathBuf> {
    let root = std::env::var_os(loupe_plugins::presets::FOLDER_VARIABLE)?;
    Some(loupe_plugins::presets::folder_for(Path::new(&root), plugin))
}

fn how_late_it_is_now(seats: &mut Seats, seat: usize) -> Option<usize> {
    let seated = seats.at(seat)?;
    let now = seated.open.latency();

    if now == seated.latency {
        return None;
    }
    seated.latency = now;
    Some(now)
}

fn say_if_it_moved(seats: &mut Seats, seat: usize, out: &Out) {
    if let Some(frames) = how_late_it_is_now(seats, seat) {
        out.say(&Reply::LatencyMoved { seat, frames });
    }
}

fn told_the_song(asked: &window::Asked) -> Option<Reply> {
    match asked {
        window::Asked::SaveTheSong => Some(Reply::SaveTheSong),
        window::Asked::UndoAnEdit => Some(Reply::UndoAnEdit),
        window::Asked::RedoAnEdit => Some(Reply::RedoAnEdit),
        _ => None,
    }
}

fn use_preset(asked: window::Asked, open: Option<&mut Open>, pane: &window::Window, plugin: &str) {
    let (Some(effect), Some(folder)) = (open, preset_folder(plugin)) else { return };
    match asked {
        window::Asked::Load(name) => {
            if let Ok(state) = loupe_plugins::presets::load(&folder, &name) {
                let _ = effect.restore(&state);
            }
        }
        window::Asked::Delete(name) => {
            if loupe_plugins::presets::remove(&folder, &name).is_ok() {
                pane.presets(&loupe_plugins::presets::list(&folder), None);
            }
        }
        window::Asked::Save(name) => {
            let saved = effect.settings().and_then(|state| loupe_plugins::presets::save(&folder, &name, &state));

            if let Ok(name) = saved {
                pane.presets(&loupe_plugins::presets::list(&folder), Some(&name));
                pane.clear_name();
            }
        }
        window::Asked::SaveTheSong | window::Asked::UndoAnEdit | window::Asked::RedoAnEdit => {}
    }
}

#[cfg(target_os = "macos")]
fn au_names() -> Result<Vec<String>, String> {
    loupe_plugins::au::Library::open(Path::new(""))
        .map(|library| library.classes().into_iter().map(|class| class.name).collect())
}

#[cfg(not(target_os = "macos"))]
fn au_names() -> Result<Vec<String>, String> {
    Err("Audio Units only run on a Mac".into())
}

#[cfg(target_os = "macos")]
fn au_open(_path: &Path, index: usize, rate: f64, block: usize) -> Result<Open, String> {
    loupe_plugins::au::Library::open(Path::new(""))
        .and_then(|library| loupe_plugins::au::Effect::start(library, index, rate, block))
        .map(Open::Au)
}

#[cfg(not(target_os = "macos"))]
fn au_open(_path: &Path, _index: usize, _rate: f64, _block: usize) -> Result<Open, String> {
    Err("Audio Units only run on a Mac".into())
}

#[cfg(test)]
mod touch_tests {
    use super::*;

    #[test]
    fn a_knob_moved_just_before_the_window_closed_is_still_told() {
        let touches = Touches::default();
        let window = Arc::new(AtomicBool::new(false));
        touches.watch(Some(window.clone()));
        window.store(true, Ordering::Relaxed);
        touches.watch(None);
        assert!(touches.taken(), "closing the window lost the knob he just turned");
        assert!(!touches.taken(), "one knob was told twice");
    }

    #[test]
    fn watching_the_same_window_again_keeps_its_touch_where_it_is() {
        let touches = Touches::default();
        let window = Arc::new(AtomicBool::new(false));
        touches.watch(Some(window.clone()));
        window.store(true, Ordering::Relaxed);
        touches.watch(Some(window.clone()));
        assert!(touches.taken());
        assert!(!touches.taken());
    }

    #[test]
    fn an_untouched_window_closing_tells_nothing() {
        let touches = Touches::default();
        touches.watch(Some(Arc::new(AtomicBool::new(false))));
        touches.watch(None);
        assert!(!touches.taken());
    }
}
