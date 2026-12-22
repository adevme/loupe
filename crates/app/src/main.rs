#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backup;
mod audio_settings;
mod cli;
mod autosaving;
mod clip_window;
mod clipboard;
mod closing;
mod crash;
mod crew;
mod crash_reports;
mod exporting;
mod files;
mod following;
mod home;
mod icons;
mod knob;
mod menus;
mod metering;
mod mixer;
mod piano_roll;
mod pointer;
mod pool;
mod routing;
mod safe_mode;
mod plugins;
mod racks;
mod readings;
mod stretching;
mod stockwin;
mod printing;
mod chains;
mod chainwin;
mod keying;
mod recording;
mod resources;
mod takes;
mod selection;
mod sampler_sheet;
mod scripting;
mod scripts;
mod settings;
mod spinner;
mod starting;
mod theme;
mod theming;
mod timeline;
mod touches;
mod usage;
mod versions;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::futures::channel::oneshot;
use iced::widget::canvas::Cache;
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Id, Operation};
use iced::widget::{
    button, canvas, column, container, horizontal_space, progress_bar, row, slider, stack, text,
    text_input, Space,
};
use iced::{keyboard, window, Alignment, Element, Length, Point, Rectangle, Size, Subscription, Task};
use loupe_engine::{
    Chains, ClipId, Command, CommandError, Edge, Engine, Fade, Frames, Input, InputChannels, InputChoice, Instrument, Note, Outcome,
    Output, Device, Project, Source, Touched, TrackId,
};

use settings::{Settings, MAX_SCALE, MIN_SCALE};
use theme::{BarItem, Palette, Side};
use timeline::{LoopRange, Timeline, Tool, View};

const AUDIO_TYPES: [&str; 8] = ["wav", "mp3", "flac", "m4a", "aac", "ogg", "aif", "aiff"];
const UNDO_STEPS: usize = 200;
const FADE_BEFORE_CLOSING_THE_OUTPUT: std::time::Duration = std::time::Duration::from_millis(40);
const SETTLE_TICKS: u8 = 6;
const SCRIPT_CHECK_MS: u64 = 100;
const STATUS_HEIGHT: f32 = 30.0;
const LOOK_IN_EVERY: u8 = 12;
pub const MASTER_OWNER: u64 = u64::MAX;
pub const MONITOR_OWNER: u64 = u64::MAX - 1;
const SETTLES_IN: std::time::Duration = std::time::Duration::from_millis(180);
const FADER_STEP_DB: f32 = 0.5;
const MASTER_STEP_PERCENT: f32 = 1.0;
const SYSTEM_INPUT: &str = "System default";
const COPIED_SHOWN_FOR: Duration = Duration::from_millis(1500);
const EXPORT_PROGRESS_STEPS: u32 = 1000;
const EMPTY_SONG_ZOOM: f64 = 100.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const SETTINGS_PAGE_HEIGHT: f32 = 330.0;

fn main() -> iced::Result {
    let typed: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let asked = cli::asked_for(&typed);

    if asked != cli::Asked::Gui {
        std::process::exit(cli::run(asked));
    }
    let shift_at_start = safe_mode::shift_held();
    crash::keep_a_record();
    let settings = Settings::load();
    let mut loaded = Palette::load(settings.theme.as_deref());
    let icon_font = loaded.icon_font.take();
    let ui_font = loaded.palette.ui;
    let first_size = START_SIZE;
    let first_window = window::Settings {
        size: first_size,
        icon: window::icon::from_file_data(include_bytes!("../assets/icon.png"), None).ok(),
        min_size: Some(Size::new(820.0, 420.0)),
        exit_on_close_request: false,
        ..window::Settings::default()
    };
    let mut loupe = iced::daemon(starting::Loupe::title, starting::Loupe::update, starting::Loupe::view)
        .subscription(starting::Loupe::subscription)
        .theme(starting::Loupe::theme)
        .scale_factor(starting::Loupe::scale)
        .font(include_bytes!("../assets/Inter-Regular.ttf").as_slice())
        .font(include_bytes!("../assets/Inter-Medium.ttf").as_slice())
        .font(include_bytes!("../assets/Inter-SemiBold.ttf").as_slice())
        .font(include_bytes!("../assets/JetBrainsMono-Regular.ttf").as_slice())
        .font(include_bytes!("../assets/JetBrainsMono-Medium.ttf").as_slice())
        .font(include_bytes!("../assets/lucide.ttf").as_slice())
        .default_font(ui_font)
        .antialiasing(true);

    if let Some(font) = icon_font {
        loupe = loupe.font(font);
    }
    let ran = loupe.run_with(move || {
        let (id, opening) = window::open(first_window);
        let (state, task) = starting::Loupe::starting(id, loaded, settings, shift_at_start);
        (state, Task::batch([opening.discard(), task]))
    });
    loupe_plugins::rack::wave_them_all_off();
    backup::mark_closed();
    usage::finish();
    ran
}

const START_SIZE: Size = Size::new(1280.0, 760.0);

#[derive(Debug, Clone)]
pub enum Message {
    TogglePlay,
    Pause,
    ToggleRecord,
    TakeReady { start: i64, keep_from: i64, retake: bool, passes: Option<recording::Passes>, punch: Option<(Frames, Frames)>, warning: Option<String>, result: Result<(Vec<(TrackId, Arc<Source>)>, Option<String>), String> },
    ToStart,
    Seek(Frames),
    Tick,
    ScriptsDue,
    LookAround,
    Import,
    Picked(Vec<PathBuf>),
    Dropped(PathBuf),
    KeyTold(loupe_stock_ui::KeyMessage),
    KeyFileHeard(String, Result<loupe_stock::Heard, String>),
    Loaded(PathBuf, Result<Arc<Source>, String>),
    Select(Option<ClipId>),
    ToggleSelect(ClipId),
    SelectMany(Vec<ClipId>),
    SelectAll,
    Join,
    LaneClicked(Frames),
    RulerClicked(Frames),
    SetLoop(LoopRange),
    RangeMade,
    ResizeTrack { track: TrackId, height: f32 },
    ResizeLane { target: loupe_engine::Target, height: f32 },
    MoveClip { clip: ClipId, track: TrackId, start: Frames },
    DragEnd,
    Split,
    Delete,
    Undo,
    Redo,
    ClipGain { clip: ClipId, db: f32 },
    SetFade { clip: ClipId, edge: Edge, fade: Fade },
    AddTrack,
    RemoveTrack(TrackId),
    ToggleMute(TrackId),
    ToggleSolo(TrackId),
    TrackPan(TrackId, f32),
    ModifiersChanged(keyboard::Modifiers),
    FirstFrame,
    ToggleArm(TrackId),
    InputChosen(String),
    BpmTyped(String),
    BpmEntered,
    SetView(View),
    Resized(Size),
    OpenSettings,
    OpenAudioSettings,
    RetryAudio,
    CloseOverlay,
    DeleteClip(ClipId),
    TrackMenu { track: TrackId, at: Point },
    TakeMenu { track: TrackId, take: usize, at: Point },
    TakesMenu { track: TrackId, at: Point },
    MixerMenu { at: Point },
    StopExport,
    MeterMenu { track: TrackId, at: Option<Point> },
    MeterPointChosen { track: TrackId, point: loupe_engine::MeterPoint },
    ResetMaxPeak(mixer::Level),
    MeterSettingDragged(metering::MeterSetting, f32),
    MeterSettingsKept,
    MeterSettingsReset,
    OpenChain(stockwin::Spot),
    SetFxMix(stockwin::Spot, usize, f32),
    ChainGrab(stockwin::Spot, usize),
    ChainOver(stockwin::Spot, usize),
    ChainDrop,
    LoadHeldBackPlugin(stockwin::Spot, usize),
    OpenFileMenu,
    OpenHelpMenu,
    OpenViewMenu,
    OpenScriptsMenu,
    RunScript(PathBuf),
    OpenScriptsFolder,
    ScriptKey(String, keyboard::Modifiers),
    OpenAbout,
    StartRename(TrackId),
    StartRenameFx(stockwin::Spot, usize),
    MixerNameClicked(TrackId),
    PointerAt(window::Id, Point),
    RenameTrackAt { track: TrackId, at: Point },
    StartColour(TrackId),
    EntryTyped(String),
    ClipNameTyped(String),
    ClipNameEntered(ClipId),
    EntryEntered,
    ColourPicked(TrackId, Option<[u8; 3]>),
    DuplicateTrack(TrackId),
    PullOutTake(TrackId, usize),
    MoveAllTakes(TrackId),
    ToggleMixer,
    MixerToItsOwnWindow,
    MixerBackUnderTheSong,
    MixerWindowOpened(window::Id),
    DroppedOn(window::Id, PathBuf),
    ResizedTo(window::Id, Size),
    WindowClosed(window::Id),
    WindowFocused(window::Id),
    MixerGrabbed,
    MixerDragged(f32),
    MixerReleased,
    MasterPercent(f32),
    ToggleMasterMute,
    ToggleCollapsed(loupe_engine::TrackId),
    SetTrackHidden { track: loupe_engine::TrackId, hidden: bool },
    ShowHiddenTracks,
    ClickedAway,
    ScaleTrackHeights(f32),
    ChooseTrack { track: loupe_engine::TrackId, as_well: bool },
    MoveTrack { track: loupe_engine::TrackId, to: usize, parent: Option<loupe_engine::TrackId> },
    MixerGrabbedStrip(usize),
    MixerOverStrip(usize),
    MixerDroppedStrip,
    NudgeTracks { down: bool },
    SetTrackParent { track: TrackId, parent: Option<TrackId> },
    OpenRouting(TrackId),
    OpenPlugins(TrackId),
    PluginFilter(String),
    PluginsFound(Vec<loupe_plugins::Found>),
    AddPlugin(TrackId, usize),
    RemovePlugin(TrackId, usize),
    BypassPlugin(TrackId, usize),
    BypassChain(stockwin::Spot),
    BypassAllFx,
    WheelOverFader(mixer::Level, iced::mouse::ScrollDelta),
    ShowPlugin(TrackId, usize),
    OpenClipPlugins(ClipId),
    ShowClipPlugin(ClipId, usize),
    MoveClipPlugin(ClipId, usize, usize),
    OpenKnobs(stockwin::Spot, usize),
    AddClipPlugin(ClipId, usize),
    RemoveClipPlugin(ClipId, usize),
    BypassClipPlugin(ClipId, usize),
    PutPoint { target: loupe_engine::Target, at: Frames, value: f32 },
    DragPoint { target: loupe_engine::Target, which: usize, at: Frames, value: f32 },
    DropPoint { target: loupe_engine::Target, which: usize },
    PointLetGo,
    AddEnvelope(loupe_engine::Target),
    RemoveEnvelope(loupe_engine::Target),
    ArmEnvelope(loupe_engine::Target, Option<loupe_engine::Mode>),
    OpenAutomation(loupe_engine::Target),
    PluginHighlight(i32),
    PluginChosen,
    Hint(Option<&'static str>),
    FxGrab(TrackId, usize),
    FxOver(usize),
    FxDrop,
    StockTurned(loupe_stock_ui::Change),
    StockTold(loupe_stock_ui::EqMessage),
    FromStock(window::Id, Box<Message>),
    AddSend { from: TrackId, to: TrackId },
    RemoveSend { from: TrackId, to: TrackId },
    SendGain { from: TrackId, to: TrackId, gain: f32 },
    SendPreFader { from: TrackId, to: TrackId, pre_fader: bool },
    SendSidechain { from: TrackId, to: TrackId, sidechain: bool },
    LevelPressed(mixer::Level),
    SendLevelPressed { from: TrackId, to: TrackId },
    SendLevelEntered,
    OpenClip(ClipId),
    Autosave,
    AutosaveDone(u64, Result<PathBuf, String>),
    AutosaveTyped(String),
    AutosaveEntered,
    KeptTyped(String),
    KeptEntered,
    Recover,
    SkipRecovery,
    CrashNoteTyped(String),
    SendCrashReport,
    CrashReportSent(Result<(), String>),
    SkipCrashReport,
    TurnFallenOff,
    LeaveFallenOn,
    NewNotesClip(TrackId),
    UseInstrument(TrackId, Instrument),
    ToggleRecordsNotes(TrackId),
    TogglePrintTakes(TrackId),
    StartInputs(TrackId),
    UseInput(TrackId, InputChannels),
    UseTake(ClipId),
    UseTakeOnTrack(TrackId, usize),
    DeleteTake(TrackId, usize),
    Comp { track: TrackId, take: usize, from: Frames, to: Frames },
    ToggleTakes(TrackId),
    DeleteUnusedTakes(TrackId),
    ShowChain(TrackId, bool),
    HearingChosen(settings::Hearing),
    VerticalDragChosen(settings::VerticalDrag),
    HearThroughChainToggled(bool),
    OpenSampler(TrackId),
    SamplerChanged(TrackId, loupe_engine::Sampler),
    PickSample(TrackId),
    SampleFile(TrackId, PathBuf),
    SampleLoaded(TrackId, Result<Arc<Source>, String>),
    RollPlaced { clip: ClipId, notes: Vec<Note>, key: u8, chosen: Vec<Note> },
    RollEdit { clip: ClipId, notes: Vec<Note>, chosen: Option<Vec<Note>> },
    RollChoose(Vec<Note>),
    RollAction(piano_roll::RollAction),
    RollSound { key: u8, on: bool },
    RollSlide { from: Option<u8>, to: u8 },
    RollDone { remember_beats: Option<f64> },
    RollView(piano_roll::RollView),
    TypedKey { key: u8, down: bool },
    ToggleTypingKeys,
    Both(Box<Message>, Box<Message>),
    OpenVersions,
    CheckForUpdates,
    UpdateChecked(Result<Option<versions::Update>, String>),
    InstallUpdate,
    UpdateDownloaded(Result<PathBuf, String>),
    UpdateLater,
    UsageToggled(bool),
    CheckUpdatesOnStart(bool),
    ToggleMetronome,
    CopyClips,
    CutClips,
    PasteClips,
    DuplicateClips,
    CountInChosen(CountIn),
    FollowChosen(following::Follow),
    PrerollChosen(CountIn),
    RecordOffsetChosen(RecordOffset),
    TogglePunch,
    ClipToTrack(ClipId, TrackId),
    ToggleClipMute(ClipId),
    TogglePreview(ClipId),
    CopyText(String),
    ShowInFolder(PathBuf),
    LevelEntered,
    SetTool(Tool),
    Refresh,
    PaintMute { clip: ClipId, muted: bool },
    SlideTake { clip: ClipId, offset: i64 },
    PaintDelete(ClipId),
    EraseTake(ClipId),
    TrimClip { clip: ClipId, start: Frames, offset: Frames, len: Frames },
    StretchClip { clip: ClipId, start: Frames, len: Frames },
    Stretched { source: Arc<Source>, stretch: f64, made: Option<Arc<Source>> },
    ToggleSnap,
    MidiInputToggled(String),
    OpenMasterPlugins,
    AddMasterPlugin(usize),
    ChainName(stockwin::Spot, String),
    SaveChain(stockwin::Spot),
    UseChain(stockwin::Spot, PathBuf),
    RemoveMasterPlugin(usize),
    BypassMasterPlugin(usize),
    ShowMasterPlugin(usize),
    OpenMonitorPlugins,
    AddMonitorPlugin(usize),
    RemoveMonitorPlugin(usize),
    BypassMonitorPlugin(usize),
    ShowMonitorPlugin(usize),
    AudioDriverChosen(audio_settings::Driver),
    AudioOutputChosen(String),
    AudioRateChosen(audio_settings::Rate),
    AudioBufferChosen(audio_settings::Buffer),
    Reopened(Result<files::Opened, String>),
    Slice { cuts: Vec<(TrackId, Frames)>, lane: Option<usize> },
    TrackGain(TrackId, f32),
    TogglePool,
    PlaceSource(usize),
    OpenProject,
    OpenWithPluginsOff,
    PluginsBackOn,
    Discard,
    SaveFirst,
    GoHome,
    NewBlank,
    NewFromTemplate(PathBuf),
    AskDeleteTemplate(PathBuf),
    DeleteTemplate,
    OpenRecent(PathBuf),
    SaveAsTemplate,
    ProjectPicked(Option<PathBuf>),
    ProjectRead(PathBuf, bool, bool, Result<files::Opened, String>),
    Save,
    SaveAs,
    SavePicked(Option<PathBuf>),
    SaveElsewhere,
    OpenExport,
    ExportSplit(bool),
    ExportFormatChosen(loupe_engine::Format),
    ExportDither(bool),
    ExportNormaliseChosen(loupe_engine::Normalise),
    ExportRangeOnly(bool),
    ExportElsewhere,
    ExportFolderPicked(Option<PathBuf>),
    StartExport,
    Exported(Result<(PathBuf, Option<String>), String>),
    ScaleDragged(f64),
    ScaleChosen,
    ScaleTyped(String),
    ScaleEntered,
    ScaleReset,
    PickFolder,
    FolderPicked(Option<PathBuf>),
    FolderReset,
    SettingsTab(SettingsTab),
    ThemeChosen(String),
    ThemeFontLoaded,
    ShowThemes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Display,
    File,
    Recording,
    Audio,
    Privacy,
}

impl SettingsTab {
    const ALL: [Self; 5] = [Self::Display, Self::File, Self::Recording, Self::Audio, Self::Privacy];

    fn label(self) -> &'static str {
        match self {
            Self::Display => "Display",
            Self::File => "File",
            Self::Recording => "Recording",
            Self::Audio => "Audio",
            Self::Privacy => "Privacy",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Run {
    Move(ClipId),
    Gain(ClipId),
    Fade(ClipId, Edge),
    TrackGain(TrackId),
    Master,
    FxMix(stockwin::Spot, usize),
    Pan(TrackId),
    Paint,
    Trim(ClipId),
    Stretch(ClipId),
    Send(TrackId, TrackId),
    Point(loupe_engine::Target),
    LaneHeight(loupe_engine::Target),
    Notes(ClipId),
    Slide(ClipId),
    Sampler(TrackId),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    None,
    Settings,
    FileMenu,
    HelpMenu,
    ViewMenu,
    ScriptsMenu,
    About,
    TrackMenu { track: TrackId, at: Point },
    TakeMenu { track: TrackId, take: usize, at: Point },
    TakesMenu { track: TrackId, at: Point },
    Exported(PathBuf, Option<String>),
    MixerMenu { at: Point },
    MeterMenu { track: TrackId, at: Point },
    Rename { track: TrackId, at: Point },
    Colour { track: TrackId, at: Point },
    Inputs { track: TrackId, at: Point, inputs: u16 },
    ConfirmDiscard(Pending),
    ConfirmDeleteTemplate(PathBuf),
    TemplateName,
    SaveName,
    Export,
    Clip(ClipId),
    Routing(TrackId),
    Sampler(TrackId),
    Plugins(TrackId),
    ClipPlugins(ClipId),
    Knobs(stockwin::Spot, usize),
    RenameFx(stockwin::Spot, usize),
    Automation(loupe_engine::Target),
    MasterPlugins,
    MonitorPlugins,
    Recover,
    CrashReport,
    PluginFell,
    Roll(ClipId),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    Open,
    Home,
    Quit,
    New,
    Template(PathBuf),
    Recent(PathBuf),
    Dropped(PathBuf),
}


impl Overlay {
    fn is_a_menu(&self) -> bool {
        matches!(
            self,
            Overlay::FileMenu
                | Overlay::HelpMenu
                | Overlay::ViewMenu
                | Overlay::ScriptsMenu
                | Overlay::TrackMenu { .. }
                | Overlay::TakeMenu { .. }
                | Overlay::TakesMenu { .. }
                | Overlay::MixerMenu { .. }
                | Overlay::MeterMenu { .. }
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Screen {
    Home,
    Song,
}

struct Aim {
    at: Point,
    taken: usize,
}

struct App {
    palette: Palette,
    heights: HashMap<TrackId, f32>,
    loop_range: LoopRange,
    tool: Tool,
    level_press: Option<(mixer::Level, Instant)>,
    editing_level: Option<mixer::Level>,
    send_press: Option<((TrackId, TrackId), Instant)>,
    editing_send: Option<(TrackId, TrackId)>,
    preview: Option<clip_window::Preview>,
    copied: Option<Instant>,
    armed: HashSet<TrackId>,
    recording: Option<recording::Recording>,
    input: Option<Input>,
    input_peaks: Vec<f32>,
    taking_shape: Vec<f32>,
    chosen_tracks: std::collections::HashSet<loupe_engine::TrackId>,
    track_meters: [metering::Meter; loupe_engine::METERS],
    master_meter: metering::Meter,
    meter_settings: metering::MeterSettings,
    meters_sampled_at: Option<Instant>,
    input_name: Option<String>,
    theme_name: Option<String>,
    theme_names: Vec<String>,
    theme_problem: Option<String>,
    input_names: Vec<String>,
    practice_input: bool,
    engine: Engine,
    racks: racks::Lending<Box<dyn Chains>>,
    fx_was: u64,
    peeks: racks::Peeks,
    stocks: Vec<stockwin::Open>,
    stocks_waiting: Vec<stockwin::Window>,
    fx_drag: Option<(TrackId, usize, usize)>,
    writing: Option<loupe_engine::Writer>,
    held_back: std::collections::HashSet<(u64, usize, bool)>,
    slot_latency: std::collections::HashMap<(u64, usize, bool), usize>,
    knob_names: HashMap<(u64, usize, usize, bool), String>,
    hint: Option<&'static str>,
    plugins_opening: bool,
    since_looked_in: u8,
    reading: Option<String>,
    found: Vec<loupe_plugins::Found>,
    scanning: bool,
    plugin_filter: String,
    chains: Vec<(String, PathBuf)>,
    chain_names: HashMap<stockwin::Spot, String>,
    plugin_highlight: usize,
    plugin_uses: plugins::Uses,
    falls: racks::Falls,
    fell: Vec<racks::Fell>,
    fell_named: HashSet<String>,
    crash_reports: Vec<crash::Waiting>,
    crash_note: String,
    crash_sending: bool,
    crash_sheet_due: bool,
    project: Project,
    undo: Vec<Project>,
    redo: Vec<Project>,
    run: Option<Run>,
    selected: Option<ClipId>,
    selection: HashSet<ClipId>,
    playing: bool,
    play_from: Frames,
    settle: u8,
    playhead: Frames,
    view: View,
    window: Size,
    bpm: String,
    loading: usize,
    problem: Option<String>,
    notice: Option<String>,
    export: settings::ExportChoices,
    export_range_only: bool,
    export_elsewhere: Option<PathBuf>,
    exporting: bool,
    stop_export: Arc<AtomicBool>,
    export_began: Option<Instant>,
    export_progress: Arc<AtomicU32>,
    startup_problem: Option<String>,
    audio_trouble: Option<String>,
    scale: f64,
    pending_scale: f64,
    scale_text: String,
    overlay: Overlay,
    overlay_window: window::Id,
    overlay_since: Option<Instant>,
    settings_tab: SettingsTab,
    entry: String,
    clip_name: String,
    pointer: Point,
    mixer_pointer: Point,
    pixels_per_point: f32,
    canvas_at: std::cell::Cell<Rectangle>,
    aim: Option<Aim>,
    chain_drag: Option<(stockwin::Spot, usize)>,
    name_clicked: Option<(TrackId, std::time::Instant)>,
    chain_over: Option<(stockwin::Spot, usize)>,
    entry_problem: Option<String>,
    main_window: window::Id,
    focused: window::Id,
    mixer_window: Option<window::Id>,
    fx_windows: Vec<chainwin::FxWindow>,
    fx_windows_closing: Vec<window::Id>,
    mixer_size: Size,
    mixer_open: bool,
    mixer_wants_alone: bool,
    mixer_drag: Option<usize>,
    mixer_over: Option<usize>,
    mixer_height: f32,
    folder: Option<PathBuf>,
    resizing_mixer: bool,
    pool_open: bool,
    path: Option<PathBuf>,
    dirty: bool,
    going: bool,
    after_saving: Option<Pending>,
    screen: Screen,
    opening: Option<(String, Instant)>,
    templates: Vec<PathBuf>,
    recent: Vec<PathBuf>,
    cache: Cache,
    autosave_minutes: u32,
    backups_kept: u32,
    autosave_text: String,
    kept_text: String,
    autosave_problem: Option<String>,
    revision: u64,
    backed_up: u64,
    remembered: u64,
    lost: Vec<backup::Lost>,
    recovering: Option<Option<PathBuf>>,
    marked: Option<backup::Place>,
    roll_view: piano_roll::RollView,
    roll_beats: f64,
    roll_chosen: Vec<Note>,
    typing_keys: bool,
    roll_copied: Vec<Note>,
    typing: HashSet<u8>,
    midi_keys: Option<loupe_engine::MidiKeys>,
    keys_aimed_at: Option<TrackId>,
    update_state: versions::UpdateState,
    quiet_check: bool,
    check_updates: bool,
    update_dismissed: bool,
    usage: usage::Usage,
    metronome: bool,
    count_in_bars: u32,
    resources: resources::Resources,
    preroll_bars: u32,
    record_offset_ms: i32,
    punch: bool,
    hear_input: settings::Hearing,
    vertical_drag: settings::VerticalDrag,
    hear_through_chain: bool,
    rec_shown: HashSet<TrackId>,
    copied_clips: Option<clipboard::Copied>,
    scripts: Vec<scripts::Script>,
    residents: Vec<scripts::Resident>,
    script_events: Vec<scripting::Event>,
    listen_level: f32,
    listen_owner: Option<PathBuf>,
    drop_cut_pass: bool,
    snap: bool,
    follow: following::Follow,
    midi_chosen: Vec<String>,
    midi_around: Vec<String>,
    stretches: stretching::Stretches,
    modifiers: keyboard::Modifiers,
    audio: loupe_engine::Device,
    audio_lists: audio_settings::Lists,
    silent: bool,
    plugins_off: racks::PluginsOff,
    open_next_safely: bool,
    touches: touches::Touches,
}

impl App {
    fn new(main: window::Id, loaded: theme::Loaded, settings: Settings, shift_at_start: bool) -> (Self, Task<Message>) {
        let scale = settings.scale;
        let silent = std::env::var("LOUPE_AUDIO").as_deref() == Ok("silent");
        let mut engine = Engine::start(if silent { Output::Silent } else { Output::Device(settings.audio.clone()) });
        let project = Project::new(engine.rate());
        engine.set_project(&project);
        engine.set_metronome(settings.metronome);
        engine.hear_through_the_chains(settings.hear_through_chain);
        let no_sound = engine.output_error().map(|e| format!("No sound: {e}"));
        let audio_trouble = audio_settings::trouble_words(engine.output_failure());
        let no_folder = settings::make_folders(settings.folder.as_deref()).err().map(|why| format!("Could not make the Loupe folder: {why}"));
        loupe_plugins::presets::keep_in(settings::presets_folder(settings.folder.as_deref()));
        loupe_plugins::chrome::wear(loaded.palette.chrome());
        let (usage_now, _) = usage::Usage::begin(&settings);
        let mut app = Self {
            palette: loaded.palette,
            heights: HashMap::new(),
            loop_range: None,
            tool: Tool::default(),
            level_press: None,
            editing_level: None,
            send_press: None,
            editing_send: None,
            preview: None,
            copied: None,
            armed: HashSet::new(),
            recording: None,
            input: None,
            input_peaks: Vec::new(),
            taking_shape: Vec::new(),
            chosen_tracks: std::collections::HashSet::new(),
            track_meters: [metering::Meter::default(); loupe_engine::METERS],
            master_meter: metering::Meter::default(),
            meter_settings: settings.meters,
            meters_sampled_at: None,
            input_name: settings.input.clone(),
            theme_name: settings.theme.clone(),
            theme_names: Vec::new(),
            theme_problem: loaded.problem,
            input_names: Vec::new(),
            practice_input: silent,
            problem: None,
            notice: None,
            export: settings.export,
            export_range_only: false,
            export_elsewhere: None,
            exporting: false,
            stop_export: Arc::new(AtomicBool::new(false)),
            export_began: None,
            export_progress: Arc::new(AtomicU32::new(0)),
            startup_problem: no_sound.or(no_folder),
            audio_trouble,
            bpm: format_bpm(project.bpm),
            engine,
            project,
            undo: Vec::new(),
            redo: Vec::new(),
            run: None,
            selected: None,
            selection: HashSet::new(),
            playing: false,
            play_from: 0,
            settle: 0,
            playhead: 0,
            view: View { zoom: EMPTY_SONG_ZOOM, scroll: 0.0, scroll_y: 0.0 },
            window: Size::new(START_SIZE.width / scale as f32, START_SIZE.height / scale as f32),
            loading: 0,
            scale,
            pending_scale: scale,
            scale_text: format_scale(scale),
            overlay: Overlay::None,
            overlay_window: main,
            overlay_since: None,
            settings_tab: SettingsTab::default(),
            entry: String::new(),
            clip_name: String::new(),
            chain_drag: None,
            name_clicked: None,
            pointer: Point::ORIGIN,
            mixer_pointer: Point::ORIGIN,
            pixels_per_point: 1.0,
            canvas_at: std::cell::Cell::new(Rectangle::new(Point::ORIGIN, Size::ZERO)),
            aim: None,
            chain_over: None,
            entry_problem: None,
            main_window: main,
            focused: main,
            mixer_window: None,
            fx_windows: Vec::new(),
            fx_windows_closing: Vec::new(),
            mixer_size: mixer::MIXER_WINDOW,
            mixer_open: settings.mixer_open,
            mixer_wants_alone: settings.mixer_alone,
            mixer_drag: None,
            mixer_over: None,
            mixer_height: settings.mixer_height.unwrap_or(mixer::MIXER_HEIGHT).max(mixer::SHORTEST_MIXER),
            resizing_mixer: false,
            folder: settings.folder.clone(),
            pool_open: false,
            path: None,
            dirty: false,
            going: false,
            after_saving: None,
            screen: Screen::Song,
            opening: None,
            templates: Vec::new(),
            recent: Vec::new(),
            cache: Cache::new(),
            autosave_minutes: settings.autosave_minutes,
            backups_kept: settings.backups_kept,
            autosave_text: settings.autosave_minutes.to_string(),
            kept_text: settings.backups_kept.to_string(),
            autosave_problem: None,
            revision: 0,
            backed_up: 0,
            remembered: 0,
            lost: Vec::new(),
            recovering: None,
            marked: None,
            roll_view: piano_roll::RollView::default(),
            roll_beats: 1.0,
            roll_chosen: Vec::new(),
            typing_keys: false,
            roll_copied: Vec::new(),
            typing: HashSet::new(),
            midi_keys: None,
            keys_aimed_at: None,
            update_state: versions::UpdateState::default(),
            quiet_check: false,
            check_updates: settings.check_updates,
            update_dismissed: false,
            usage: usage_now,
            metronome: settings.metronome,
            count_in_bars: settings.count_in_bars,
            resources: resources::Resources::new(),
            preroll_bars: settings.preroll_bars,
            record_offset_ms: settings.record_offset_ms,
            punch: settings.punch,
            hear_input: settings.hear_input,
            vertical_drag: settings.vertical_drag,
            hear_through_chain: settings.hear_through_chain,
            rec_shown: HashSet::new(),
            copied_clips: None,
            scripts: Vec::new(),
            residents: Vec::new(),
            script_events: Vec::new(),
            listen_level: 1.0,
            listen_owner: None,
            drop_cut_pass: false,
            snap: settings.snap,
            follow: settings.follow,
            midi_chosen: settings.midi_inputs.clone().unwrap_or_default(),
            midi_around: loupe_engine::MidiKeys::around(),
            stretches: stretching::Stretches::default(),
            modifiers: keyboard::Modifiers::default(),
            audio: settings.audio.clone(),
            audio_lists: audio_settings::Lists::default(),
            silent,
            racks: racks::Lending::default(),
            fx_was: 0,
            peeks: racks::Peeks::default(),
            stocks: Vec::new(),
            stocks_waiting: Vec::new(),
            fx_drag: None,
            writing: None,
            held_back: std::collections::HashSet::new(),
            slot_latency: std::collections::HashMap::new(),
            knob_names: HashMap::new(),
            found: Vec::new(),
            scanning: true,
            hint: None,
            plugins_opening: false,
            since_looked_in: 0,
            reading: None,
            plugin_filter: String::new(),
            chains: Vec::new(),
            chain_names: HashMap::new(),
            plugin_highlight: 0,
            plugin_uses: plugins::Uses::load(),
            plugins_off: racks::PluginsOff::default(),
            open_next_safely: false,
            falls: racks::Falls::default(),
            fell: Vec::new(),
            fell_named: HashSet::new(),
            crash_reports: crash::waiting(),
            crash_note: String::new(),
            crash_sending: false,
            crash_sheet_due: false,
            touches: touches::Touches::default(),
        };
        app.crash_sheet_due = !app.crash_reports.is_empty();
        app.note_audio_for_crashes();
        let (projects, audio): (Vec<PathBuf>, Vec<PathBuf>) = std::env::args_os()
            .skip(1)
            .map(PathBuf::from)
            .partition(|path| path.extension().is_some_and(|extension| extension == files::EXTENSION));
        let task = match projects.into_iter().next() {
            Some(project) => {
                let safely = shift_at_start || app.wants_safe_open();
                app.read_project(project, false, safely)
            }
            None if audio.is_empty() => {
                app.screen = Screen::Home;
                app.window = START_SIZE;
                app.refresh_home();
                Task::none()
            }
            None => app.import(audio),
        };
        app.lost = backup::find_lost();

        if !app.lost.is_empty() {
            app.overlay = Overlay::Recover;
        }
        app.find_scripts();
        app.keep_safe();
        app.listen_to_keyboards();
        let measure = window::get_size(main).map(Message::Resized);
        let mixer = if app.mixer_open && settings.mixer_alone && app.screen != Screen::Home { app.mixer_to_its_own_window() } else { Task::none() };
        let hunt = Task::perform(async { plugins::find_plugins() }, Message::PluginsFound);
        let look = if app.check_updates {
            app.quiet_check = true;
            app.check_for_updates()
        } else {
            Task::none()
        };
        let started = app.autostart_scripts();
        (app, Task::batch([task, measure, mixer, hunt, look, started]))
    }

    #[cfg(test)]
    pub(crate) fn bare() -> Self {
        let mut engine = Engine::start(Output::Silent);
        let project = Project::new(engine.rate());
        engine.set_project(&project);
        let main = window::Id::unique();
        Self {
            palette: theme::NEUTRAL,
            heights: HashMap::new(),
            loop_range: None,
            tool: Tool::default(),
            level_press: None,
            editing_level: None,
            send_press: None,
            editing_send: None,
            preview: None,
            copied: None,
            armed: HashSet::new(),
            recording: None,
            input: None,
            input_peaks: Vec::new(),
            taking_shape: Vec::new(),
            chosen_tracks: std::collections::HashSet::new(),
            track_meters: [metering::Meter::default(); loupe_engine::METERS],
            master_meter: metering::Meter::default(),
            meter_settings: metering::MeterSettings::default(),
            meters_sampled_at: None,
            input_name: None,
            theme_name: None,
            theme_names: Vec::new(),
            theme_problem: None,
            input_names: Vec::new(),
            practice_input: true,
            problem: None,
            notice: None,
            export: settings::ExportChoices::from_settings(|_| None),
            export_range_only: false,
            export_elsewhere: None,
            exporting: false,
            stop_export: Arc::new(AtomicBool::new(false)),
            export_began: None,
            export_progress: Arc::new(AtomicU32::new(0)),
            startup_problem: None,
            audio_trouble: None,
            bpm: format_bpm(project.bpm),
            engine,
            project,
            undo: Vec::new(),
            redo: Vec::new(),
            run: None,
            selected: None,
            selection: HashSet::new(),
            playing: false,
            play_from: 0,
            settle: 0,
            playhead: 0,
            view: View { zoom: EMPTY_SONG_ZOOM, scroll: 0.0, scroll_y: 0.0 },
            window: START_SIZE,
            loading: 0,
            scale: 1.0,
            pending_scale: 1.0,
            scale_text: format_scale(1.0),
            overlay: Overlay::None,
            overlay_window: main,
            overlay_since: None,
            settings_tab: SettingsTab::default(),
            entry: String::new(),
            clip_name: String::new(),
            chain_drag: None,
            name_clicked: None,
            pointer: Point::ORIGIN,
            mixer_pointer: Point::ORIGIN,
            pixels_per_point: 1.0,
            canvas_at: std::cell::Cell::new(Rectangle::new(Point::ORIGIN, Size::ZERO)),
            aim: None,
            chain_over: None,
            entry_problem: None,
            main_window: main,
            focused: main,
            mixer_window: None,
            fx_windows: Vec::new(),
            fx_windows_closing: Vec::new(),
            mixer_size: mixer::MIXER_WINDOW,
            mixer_open: false,
            mixer_wants_alone: false,
            mixer_drag: None,
            mixer_over: None,
            mixer_height: mixer::MIXER_HEIGHT,
            resizing_mixer: false,
            folder: None,
            pool_open: false,
            path: None,
            dirty: false,
            going: false,
            after_saving: None,
            screen: Screen::Song,
            opening: None,
            templates: Vec::new(),
            recent: Vec::new(),
            cache: Cache::new(),
            autosave_minutes: 0,
            backups_kept: 0,
            autosave_text: String::new(),
            kept_text: String::new(),
            autosave_problem: None,
            revision: 0,
            backed_up: 0,
            remembered: 0,
            lost: Vec::new(),
            recovering: None,
            marked: None,
            roll_view: piano_roll::RollView::default(),
            roll_beats: 1.0,
            roll_chosen: Vec::new(),
            typing_keys: false,
            roll_copied: Vec::new(),
            typing: HashSet::new(),
            midi_keys: None,
            keys_aimed_at: None,
            update_state: versions::UpdateState::default(),
            quiet_check: false,
            check_updates: false,
            update_dismissed: false,
            usage: usage::Usage::default(),
            metronome: false,
            count_in_bars: 0,
            resources: resources::Resources::new(),
            preroll_bars: 0,
            record_offset_ms: 0,
            punch: false,
            hear_input: settings::Hearing::default(),
            vertical_drag: settings::VerticalDrag::default(),
            hear_through_chain: false,
            rec_shown: HashSet::new(),
            copied_clips: None,
            scripts: Vec::new(),
            residents: Vec::new(),
            script_events: Vec::new(),
            listen_level: 1.0,
            listen_owner: None,
            drop_cut_pass: false,
            snap: false,
            follow: following::Follow::default(),
            midi_chosen: Vec::new(),
            midi_around: Vec::new(),
            stretches: stretching::Stretches::default(),
            modifiers: keyboard::Modifiers::default(),
            audio: loupe_engine::Device::default(),
            audio_lists: audio_settings::Lists::default(),
            silent: true,
            racks: racks::Lending::default(),
            fx_was: 0,
            peeks: racks::Peeks::default(),
            stocks: Vec::new(),
            stocks_waiting: Vec::new(),
            fx_drag: None,
            writing: None,
            held_back: std::collections::HashSet::new(),
            slot_latency: std::collections::HashMap::new(),
            knob_names: HashMap::new(),
            found: Vec::new(),
            scanning: false,
            hint: None,
            plugins_opening: false,
            since_looked_in: 0,
            reading: None,
            plugin_filter: String::new(),
            chains: Vec::new(),
            chain_names: HashMap::new(),
            plugin_highlight: 0,
            plugin_uses: plugins::Uses::default(),
            plugins_off: racks::PluginsOff::default(),
            open_next_safely: false,
            falls: racks::Falls::default(),
            fell: Vec::new(),
            fell_named: HashSet::new(),
            crash_reports: Vec::new(),
            crash_note: String::new(),
            crash_sending: false,
            crash_sheet_due: false,
            touches: touches::Touches::default(),
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let before = self.overlay.clone();
        let mut task = self.with_overlay_time(message);

        if std::mem::discriminant(&self.overlay) != std::mem::discriminant(&before) {
            self.overlay_since = matches!(self.overlay, Overlay::None).then_some(None).unwrap_or(Some(Instant::now()));
        }

        if self.overlay != before {
            self.overlay_window = match self.overlay {
                Overlay::None => self.main_window,
                _ => self.opens_in_front(),
            };

            if self.overlay != Overlay::None && self.fx_window_at(self.focused).is_some() {
                task = Task::batch([task, window::gain_focus(self.overlay_window)]);
            }
        }
        task = Task::batch([task, self.deliver_script_events()]);
        task = Task::batch([task, self.settle_fx_windows(), self.settle_stock_windows()]);

        if !self.a_window_of_ours(self.overlay_window) {
            self.overlay_window = self.main_window;

            if self.overlay.is_a_menu() {
                self.overlay = Overlay::None;
                self.overlay_since = None;
            }
        }
        task
    }

    pub(crate) fn opens_in_front(&self) -> window::Id {
        let behind = self.fx_window_at(self.focused).map_or(self.focused, |fx| fx.home);
        match self.a_window_of_ours(behind) {
            true => behind,
            false => self.main_window,
        }
    }

    fn a_window_of_ours(&self, window: window::Id) -> bool {
        window == self.main_window || self.mixer_window == Some(window)
    }

    pub(crate) fn overlay_is_in(&self, window: window::Id) -> bool {
        self.overlay_window == window
    }

    pub(crate) fn room_for_the_overlay(&self) -> Size {
        match self.mixer_window == Some(self.overlay_window) {
            true => self.mixer_size,
            false => self.window,
        }
    }

    fn with_overlay_time(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        let task = Task::batch([task, self.stretch_waiting()]);
        self.keep_safe();
        self.aim_keys();
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        let message = match (&self.overlay, message) {
            (Overlay::Roll(_), Message::Delete) => Message::RollAction(piano_roll::RollAction::Delete),
            (Overlay::Roll(_), Message::CopyClips) => Message::RollAction(piano_roll::RollAction::Copy),
            (Overlay::Roll(_), Message::CutClips) => Message::RollAction(piano_roll::RollAction::Cut),
            (Overlay::Roll(_), Message::PasteClips) => Message::RollAction(piano_roll::RollAction::Paste),
            (Overlay::Roll(_), Message::DuplicateClips) => Message::RollAction(piano_roll::RollAction::Duplicate),
            (Overlay::Roll(_), Message::SelectAll) => Message::RollAction(piano_roll::RollAction::SelectAll),
            (Overlay::Roll(_), Message::CloseOverlay) if !self.roll_chosen.is_empty() => Message::RollAction(piano_roll::RollAction::Clear),
            (_, message) => message,
        };
        let roll_open = matches!(self.overlay, Overlay::Roll(_));
        let fine_in_the_roll = roll_open && matches!(message, Message::TogglePlay | Message::ToStart | Message::Undo | Message::Redo);
        let belongs_to_the_song = matches!(
            message,
            Message::TogglePlay
                | Message::ToggleRecord
                | Message::ToStart
                | Message::Split
                | Message::Delete
                | Message::CopyClips
                | Message::CutClips
                | Message::PasteClips
                | Message::DuplicateClips
                | Message::Undo
                | Message::Redo
                | Message::Import
        );

        if (self.overlay != Overlay::None || self.screen == Screen::Home) && belongs_to_the_song && !fine_in_the_roll {
            return Task::none();
        }
        let would_break_the_take = matches!(
            message,
            Message::ToggleArm(_)
                | Message::RemoveTrack(_)
                | Message::InputChosen(_)
                | Message::GoHome
                | Message::OpenProject
                | Message::OpenWithPluginsOff
                | Message::OpenRecent(_)
                | Message::NewBlank
                | Message::NewFromTemplate(_)
                | Message::ProjectPicked(_)
        );

        if self.recording.is_some() && would_break_the_take {
            self.notice = Some("Stop recording first.".into());
            return Task::none();
        }
        match message {
            Message::ToggleRecord => return self.toggle_recording(),
            Message::TakeReady { start, keep_from, retake, passes, punch, warning, result } => {
                let printing = result.as_ref().ok().and_then(|(_, trouble)| trouble.clone());
                self.place_take(start, keep_from, retake, passes, punch, result.map(|(sources, _)| sources));

                if let Some(why) = printing {
                    self.problem = Some(format!("The take is kept dry, the Rec plugins could not be printed: {why}"));
                }

                if warning.is_some() {
                    self.problem = warning;
                }
            }
            Message::TogglePlay => {
                if self.recording.is_some() {
                    return self.finish_recording();
                }

                if self.playing {
                    self.stop_playing();
                    self.seek(self.play_from);
                } else {
                    self.start_playing();
                }
            }
            Message::Pause => {
                if self.recording.is_some() {
                    return self.finish_recording();
                }
                match self.playing {
                    true => self.stop_playing(),
                    false => self.start_playing(),
                }
            }
            Message::ToStart => self.seek(0),
            Message::Seek(to) => self.seek(to),
            Message::LookAround => {
                let hosts = self.plugin_hosts();
                self.resources.look(&hosts);
                self.look_for_touches();

                return self.take_plugin_window_chords();
            }
            Message::Tick => {
                let punched_out = self.recording.as_ref().and_then(|recording| recording.punch).is_some_and(|(_, to)| self.engine.position() >= to);

                if punched_out {
                    return self.finish_recording();
                }

                if self.plugins_opening {
                    self.since_looked_in += 1;

                    if self.since_looked_in >= LOOK_IN_EVERY {
                        self.since_looked_in = 0;
                        self.nudge_racks();
                    }
                }

                if let Some(recording) = self.recording.as_mut() {
                    recording.taped.extend(self.engine.taped_keys());

                    if recording.began.is_none() {
                        recording.began = self.input.as_ref().and_then(Input::take_began).map(|at| self.engine.position_at(at));
                    }
                }

                if self.touches.due() {
                    self.keep_plugin_edits();
                }
                self.keep_writing();
                self.take_falls();

                if let Some(why) = loupe_plugins::sandbox::windows_that_failed().pop() {
                    self.problem = Some(why);
                }

                for open in &mut self.stocks {
                    open.editor.tick();
                }

                if self.copied.is_some_and(|at| at.elapsed() > COPIED_SHOWN_FOR) {
                    self.copied = None;
                }

                if let Some(input) = &self.input {
                    self.taking_shape = match self.recording.is_some() {
                        true => input.shape(),
                        false => Vec::new(),
                    };
                }
                self.sample_meters_when_due(Instant::now());
                self.engine.collect();
                self.settle = self.settle.saturating_sub(1);
                let position = self.engine.position();

                if position != self.playhead {
                    let was = std::mem::replace(&mut self.playhead, position);
                    self.follow(was);
                }

                return self.take_plugin_window_chords();
            }
            Message::Import => {
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .add_filter("Audio", &AUDIO_TYPES)
                            .set_title("Import audio")
                            .pick_files()
                            .await
                            .map(|files| files.iter().map(|f| f.path().to_path_buf()).collect())
                            .unwrap_or_default()
                    },
                    Message::Picked,
                );
            }
            Message::Picked(paths) => {
                self.aim = None;

                return self.import(paths);
            }
            Message::KeyTold(message) => self.key_told(message),
            Message::KeyFileHeard(name, result) => self.key_file_heard(name, result),
            Message::DroppedOn(window, path) if self.key_wants_file(window) => return self.read_key_from(path),
            Message::DroppedOn(window, path) if window == self.main_window => return self.update(Message::Dropped(path)),
            Message::ResizedTo(window, size) if window == self.main_window => return self.update(Message::Resized(size)),
            Message::ResizedTo(window, size) if self.mixer_window == Some(window) => self.mixer_size = size,
            Message::DroppedOn(..) | Message::ResizedTo(..) => {}
            Message::Dropped(path) => {
                if let Overlay::Sampler(track) = self.overlay {
                    return self.load_sample(track, path);
                }

                if files::is_a_project(&path) {
                    return self.ask_before(Pending::Dropped(path));
                }
                self.take_aim();

                return self.import(vec![path]);
            }
            Message::Loaded(path, result) => {
                self.loading = self.loading.saturating_sub(1);
                match result {
                    Ok(source) => {
                        let already_here = self.project.sources.iter().find(|kept| kept.path == source.path && !kept.frames.is_empty());
                        let source = already_here.cloned().unwrap_or(source);
                        self.place(source);
                    }
                    Err(why) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        self.problem = Some(format!("Could not import {name}: {why}"));
                    }
                }

                if self.loading == 0 {
                    self.aim = None;
                }
            }
            Message::Select(clip) => self.choose(clip),
            Message::ToggleSelect(clip) => {
                let mut chosen = self.selection.clone();

                if !chosen.remove(&clip) {
                    chosen.insert(clip);
                }
                self.choose(chosen);
            }
            Message::SelectMany(clips) => self.choose(clips),
            Message::SelectAll => {
                let every: Vec<ClipId> = self.project.clips().map(|clip| clip.id).collect();
                self.choose(every);
            }
            Message::Join => self.join_selection(),
            Message::LaneClicked(at) => {
                self.choose(None);
                self.seek(at);
            }
            Message::RulerClicked(at) => self.seek(at),
            Message::SetLoop(range) => self.set_loop(range),
            Message::RangeMade => {
                if let (Some((start, _)), false) = (self.loop_range, self.playing) {
                    self.seek(start);
                }
            }
            Message::ResizeLane { target, height } => {
                self.edit(Some(Run::LaneHeight(target)), Command::SizeEnvelopeLane { target, height: Some(height) });
            }
            Message::ResizeTrack { track, height } => {
                match self.chosen_tracks.contains(&track) {
                    true => {
                        let together: Vec<TrackId> = self.chosen_tracks.iter().copied().collect();

                        for chosen in together {
                            self.heights.insert(chosen, height);
                        }
                    }
                    false => {
                        self.heights.insert(track, height);
                    }
                }
                self.cache.clear();
            }
            Message::MoveClip { clip, track, start } => self.move_clips(clip, track, start),
            Message::DragEnd => {
                self.run = None;
                self.reading = None;
                self.stop_writing();
            }
            Message::Split => self.split(),
            Message::CopyClips => {
                self.copy_clips();
            }
            Message::CutClips => self.cut_clips(),
            Message::PasteClips => self.paste_clips(),
            Message::DuplicateClips => self.duplicate_clips(),
            Message::Delete => {
                let chosen: Vec<ClipId> = self.selection.iter().copied().collect();

                if !chosen.is_empty() {
                    self.delete_parts(chosen, None);
                }
            }
            Message::Undo => {
                self.keep_plugin_edits_first();

                if let Some(earlier) = self.undo.pop() {
                    self.redo.push(std::mem::replace(&mut self.project, earlier));
                    self.restored();
                }
            }
            Message::Redo => {
                self.keep_plugin_edits_first();

                if let Some(later) = self.redo.pop() {
                    self.undo.push(std::mem::replace(&mut self.project, later));
                    self.restored();
                }
            }
            Message::ClipGain { clip, db } => {
                let Some(lead) = self.project.clip(clip).map(|found| found.gain) else {
                    return Task::none();
                };
                let shift = db - 20.0 * lead.max(1e-6).log10();
                let gains: Vec<(ClipId, f32)> = self
                    .affected_by(clip)
                    .into_iter()
                    .filter_map(|id| self.project.clip(id).map(|found| (id, found.gain)))
                    .map(|(id, was)| {
                        let now = if id == clip { db } else { (20.0 * was.max(1e-6).log10() + shift).clamp(timeline::MIN_GAIN_DB, timeline::MAX_GAIN_DB) };
                        (id, 10f32.powf(now / 20.0))
                    })
                    .collect();
                self.transact(Some(Run::Gain(clip)), |project| {
                    let mut last = Outcome::Done;

                    for (clip, gain) in gains {
                        last = project.apply(Command::SetClipGain { clip, gain })?;
                    }
                    Ok(last)
                });
            }
            Message::SetFade { clip, edge, fade } => {
                self.edit(Some(Run::Fade(clip, edge)), Command::SetClipFade { clip, edge, fade });
            }
            Message::AddTrack => {
                let name = format!("Track {}", self.project.tracks.len() + 1);
                self.edit(None, Command::AddTrack { name });
            }
            Message::RemoveTrack(track) => {
                self.heights.remove(&track);
                self.armed.remove(&track);
                self.listen_if_armed();
                self.edit(None, Command::RemoveTrack(track));
                self.forget_gone_clips();
            }
            Message::ToggleArm(track) => {
                if !self.armed.remove(&track) {
                    self.armed.insert(track);
                }
                self.happened(scripting::Event::Arm { track, armed: self.armed.contains(&track) });
                self.listen_if_armed();
                self.cache.clear();
            }
            Message::InputChosen(name) => {
                let chosen = (name != SYSTEM_INPUT).then_some(name);
                let saved = match &chosen {
                    Some(name) => settings::save("input", name),
                    None => settings::forget("input"),
                };

                if let Err(why) = saved {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
                self.input_name = chosen;
                self.input = None;
                self.listen_if_armed();
            }
            Message::ModifiersChanged(modifiers) => self.modifiers = modifiers,
            Message::FirstFrame => {}
            Message::TrackPan(track, pan) => {
                let pan = pan.clamp(-1.0, 1.0);
                self.edit(Some(Run::Pan(track)), Command::SetTrackPan { track, pan });
                let name = self.project.track(track).map(|found| found.name.clone()).unwrap_or_default();
                self.reading = Some(format!("{name}  pan {}", mixer::pan_text(pan)));
            }
            Message::ToggleSolo(track) => self.toggle_solo(track),
            Message::ToggleMute(track) => {
                if let Some(muted) = self.project.track(track).map(|t| !t.muted) {
                    self.edit(None, Command::SetTrackMuted { track, muted });
                }
            }
            Message::BpmTyped(typed) => {
                if typed.len() <= 6 && typed.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    self.bpm = typed;
                }
            }
            Message::BpmEntered => {
                if let Ok(bpm) = self.bpm.parse::<f64>() {
                    self.edit(None, Command::SetBpm(bpm));
                }
                self.bpm = format_bpm(self.project.bpm);

                return unfocus();
            }
            Message::SetView(view) => {
                self.view = view;
                self.cache.clear();
            }
            Message::Resized(size) => {
                if size != self.window {
                    self.window = size;
                    self.cache.clear();
                }
            }
            Message::OpenSettings => {
                self.input_names = loupe_engine::input_devices();
                self.theme_names = theme::available();
                self.overlay = Overlay::Settings;
                self.pending_scale = self.scale;
                self.scale_text = format_scale(self.scale);
            }
            Message::OpenAudioSettings => {
                self.settings_tab = SettingsTab::Audio;
                self.refresh_audio_lists();
                self.input_names = loupe_engine::input_devices();
                self.theme_names = theme::available();
                self.overlay = Overlay::Settings;
                self.pending_scale = self.scale;
                self.scale_text = format_scale(self.scale);
            }
            Message::RetryAudio => return self.restart_audio(),
            Message::CloseOverlay if self.overlay == Overlay::PluginFell => self.settle_fallen(false),
            Message::CloseOverlay => {
                if matches!(self.overlay, Overlay::Roll(_)) {
                    self.engine.silence_notes();
                    self.typing.clear();
                }

                if self.overlay == Overlay::None && self.went_wrong().is_none() {
                    self.choose(None);
                    self.set_loop(None);
                }
                self.problem = None;
                self.startup_problem = None;
                self.theme_problem = None;
                self.after_saving = None;
                self.overlay = Overlay::None;
                self.editing_level = None;
                self.editing_send = None;
                self.stop_preview();
            }
            Message::OpenClip(clip) => {
                self.choose([clip]);

                if self.project.clip(clip).is_some_and(|found| found.is_notes()) {
                    self.open_roll(clip);
                } else {
                    self.clip_name = self.project.clip(clip).map(|found| found.called().to_string()).unwrap_or_default();
                    self.overlay = Overlay::Clip(clip);
                }
            }
            Message::NewNotesClip(track) => self.new_notes_clip(track),
            Message::OpenSampler(track) => self.open_sampler(track),
            Message::SamplerChanged(track, sampler) => self.change_sampler(track, sampler),
            Message::PickSample(track) => return self.pick_sample(track),
            Message::SampleFile(track, path) => return self.load_sample(track, path),
            Message::SampleLoaded(track, result) => self.sample_loaded(track, result),
            Message::UseTake(clip) => self.use_clip_take(clip),
            Message::DeleteTake(track, take) => self.delete_take(track, take),
            Message::UseTakeOnTrack(track, take) => self.use_take_on_track(track, take),
            Message::Comp { track, take, from, to } => self.comp(track, take, from, to),
            Message::ToggleTakes(track) => {
                self.overlay = Overlay::None;
                self.toggle_takes(track);
            }
            Message::DeleteUnusedTakes(track) => {
                self.overlay = Overlay::None;
                self.delete_unused_takes(track);
            }
            Message::TogglePrintTakes(track) => {
                self.overlay = Overlay::None;

                if let Some(on) = self.project.track(track).map(|t| !t.print_takes) {
                    self.edit(None, Command::SetPrintTakes { track, on });
                }
            }
            Message::StartInputs(track) => {
                if let Overlay::TrackMenu { at, .. } = &self.overlay {
                    let inputs = self.input.as_ref().map(Input::inputs).or_else(|| loupe_engine::input_count(&self.input_choice())).unwrap_or(0);
                    self.overlay = Overlay::Inputs { track, at: *at, inputs };
                }
            }
            Message::UseInput(track, input) => {
                self.overlay = Overlay::None;
                self.edit(None, Command::SetTrackInput { track, input });
            }
            Message::ShowChain(track, record) => {
                if record {
                    self.rec_shown.insert(track);
                } else {
                    self.rec_shown.remove(&track);
                }
            }
            Message::VerticalDragChosen(chosen) => {
                self.vertical_drag = chosen;

                if let Err(why) = settings::save("vertical_drag", chosen.saved_as()) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::HearingChosen(chosen) => {
                self.hear_input = chosen;

                if let Err(why) = settings::save("hear_input", chosen.saved_as()) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
                self.listen_if_armed();
            }
            Message::HearThroughChainToggled(on) => {
                self.hear_through_chain = on;

                if let Err(why) = settings::save("hear_through_chain", if on { "on" } else { "off" }) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
                self.engine.hear_through_the_chains(on);
            }
            Message::ToggleRecordsNotes(track) => {
                self.overlay = Overlay::None;

                if let Some(on) = self.project.track(track).map(|t| !t.records_notes) {
                    self.edit(None, Command::SetRecordsNotes { track, on });
                    self.listen_if_armed();
                }
            }
            Message::UseInstrument(track, instrument) => {
                self.overlay = Overlay::None;
                self.edit(None, Command::SetInstrument { track, instrument });
            }
            Message::RollPlaced { clip, notes, key, chosen } => {
                self.edit(Some(Run::Notes(clip)), Command::SetNotes { clip, notes });
                self.roll_chosen = chosen;
                self.sound(key, true);
            }
            Message::RollEdit { clip, notes, chosen } => {
                self.edit(Some(Run::Notes(clip)), Command::SetNotes { clip, notes });

                if let Some(chosen) = chosen {
                    self.roll_chosen = chosen;
                }
            }
            Message::RollChoose(chosen) => self.roll_chosen = chosen,
            Message::RollAction(action) => self.roll_action(action),
            Message::RollSound { key, on } => self.sound(key, on),
            Message::RollSlide { from, to } => {
                if let Some(from) = from {
                    self.sound(from, false);
                }
                self.sound(to, true);
            }
            Message::RollDone { remember_beats } => {
                self.run = None;

                if let Some(beats) = remember_beats {
                    self.roll_beats = beats;
                }
            }
            Message::RollView(view) => self.roll_view = view,
            Message::ToggleTypingKeys => {
                self.typing_keys = !self.typing_keys;

                if !self.typing_keys {
                    for key in std::mem::take(&mut self.typing) {
                        self.sound(key, false);
                    }
                }
                self.notice = self.typing_keys.then(|| "Your letter keys now play notes on the armed note track. Ctrl+T turns this off, Ctrl+R records.".into());
            }
            Message::TypedKey { key, down } => {
                let fresh = if down { self.typing.insert(key) } else { self.typing.remove(&key) };

                if fresh {
                    self.sound(key, down);
                }
            }
            Message::Both(first, second) => {
                let first = self.handle(*first);
                let second = self.handle(*second);

                return Task::batch([first, second]);
            }
            Message::ClipToTrack(clip, track) => {
                if let Some(start) = self.project.clip(clip).map(|clip| clip.start) {
                    self.edit(None, Command::MoveClip { clip, track, start });
                }
            }
            Message::ToggleClipMute(clip) => {
                if let Some(muted) = self.project.clip(clip).map(|clip| !clip.muted) {
                    self.edit(None, Command::SetClipMuted { clip, muted });
                }
            }
            Message::TogglePreview(clip) => self.toggle_preview(clip),
            Message::CopyText(copied) => {
                self.copied = Some(Instant::now());

                return iced::clipboard::write(copied);
            }
            Message::ShowInFolder(file) => {
                if let Err(why) = files::show_in_folder(&file) {
                    self.problem = Some(format!("Could not open the folder: {why}"));
                }
            }
            Message::DeleteClip(clip) => self.delete_parts(self.affected_by(clip), None),
            Message::TrackMenu { track, at } => self.overlay = Overlay::TrackMenu { track, at },
            Message::TakesMenu { track, at } => self.overlay = Overlay::TakesMenu { track, at },
            Message::MoveAllTakes(track) => self.move_all_takes(track),
            Message::TakeMenu { track, take, at } => self.overlay = Overlay::TakeMenu { track, take, at },
            Message::PullOutTake(track, take) => self.pull_out_take(track, take),
            Message::MixerMenu { at } => self.overlay = Overlay::MixerMenu { at },
            Message::MeterMenu { track, at } => {
                let at = at.unwrap_or(if self.mixer_window.is_some() { self.mixer_pointer } else { self.pointer });
                self.overlay = Overlay::MeterMenu { track, at };
            }
            Message::MeterPointChosen { track, point } => {
                self.overlay = Overlay::None;

                if self.project.track(track).is_some_and(|found| found.meter != point) {
                    self.edit(None, Command::SetTrackMeter { track, point });
                    self.forget_track_meter(track);
                }
            }
            Message::ResetMaxPeak(level) => self.reset_max_peak(level),
            Message::MeterSettingDragged(which, value) => self.meter_settings = which.set(self.meter_settings, value),
            Message::MeterSettingsKept => self.keep_meter_settings(),
            Message::MeterSettingsReset => {
                self.meter_settings = metering::MeterSettings::default();
                self.keep_meter_settings();
            }
            Message::StopExport => self.stop_export.store(true, Ordering::Relaxed),
            Message::ClickedAway => {
                let settled = self.overlay_since.is_none_or(|at| at.elapsed() > SETTLES_IN);

                if settled {
                    return self.update(Message::CloseOverlay);
                }
            }
            Message::OpenChain(spot) => return self.open_fx_window(spot),
            Message::SetFxMix(spot, slot, mix) => self.set_fx_mix(spot, slot, mix),
            Message::ChainGrab(spot, slot) => {
                self.chain_drag = Some((spot, slot));
                self.chain_over = Some((spot, slot));
            }
            Message::ChainOver(spot, slot) => {
                if self.chain_drag.is_some() {
                    self.chain_over = Some((spot, slot));
                }
            }
            Message::ChainDrop => self.drop_chain(),
            Message::LoadHeldBackPlugin(spot, slot) => self.load_held_back_plugin(spot, slot),
            Message::OpenFileMenu => self.overlay = Overlay::FileMenu,
            Message::OpenHelpMenu => self.overlay = Overlay::HelpMenu,
            Message::OpenViewMenu => self.overlay = Overlay::ViewMenu,
            Message::OpenScriptsMenu => {
                self.find_scripts();
                self.overlay = Overlay::ScriptsMenu;
            }
            Message::RunScript(path) => return self.run_script(&path),
            Message::ScriptsDue => return self.run_due_scripts(),
            Message::OpenScriptsFolder => self.open_scripts_folder(),
            Message::ScriptKey(key, modifiers) => {
                if self.overlay == Overlay::None && self.screen == Screen::Song {
                    return self.script_key(&key, modifiers);
                }
            }
            Message::OpenAbout => self.overlay = Overlay::About,
            Message::StartRename(track) => {
                if let (Overlay::TrackMenu { at, .. }, Some(found)) = (&self.overlay, self.project.track(track)) {
                    self.entry = found.name.clone();
                    self.overlay = Overlay::Rename { track, at: *at };

                    return Task::batch([text_input::focus(menus::ENTRY_ID), text_input::select_all(menus::ENTRY_ID)]);
                }
            }
            Message::PointerAt(window, at) => {
                if window == self.main_window {
                    self.pointer = at;
                    self.pixels_per_point = pointer::pixels_per_point(self.scale);
                } else if self.mixer_window == Some(window) {
                    self.mixer_pointer = at;
                }
            }
            Message::MixerNameClicked(track) => {
                let now = std::time::Instant::now();
                let again = self.name_clicked.is_some_and(|(was, when)| was == track && now.duration_since(when) < DOUBLE_CLICK);
                self.name_clicked = (!again).then_some((track, now));

                if again {
                    if let Some(found) = self.project.track(track) {
                        self.entry = found.name.clone();
                        self.overlay = Overlay::Rename { track, at: Point::ORIGIN };

                        return Task::batch([text_input::focus(menus::ENTRY_ID), text_input::select_all(menus::ENTRY_ID)]);
                    }
                }
            }
            Message::StartRenameFx(spot, slot) => {
                if let Some(fx) = self.chain_of(spot).and_then(|chain| chain.get(slot)) {
                    self.entry = fx.name.clone();
                    self.overlay = Overlay::RenameFx(spot, slot);

                    return Task::batch([text_input::focus(menus::ENTRY_ID), text_input::select_all(menus::ENTRY_ID)]);
                }
            }
            Message::RenameTrackAt { track, at } => {
                if let Some(found) = self.project.track(track) {
                    self.entry = found.name.clone();
                    self.overlay = Overlay::Rename { track, at };

                    return Task::batch([text_input::focus(menus::ENTRY_ID), text_input::select_all(menus::ENTRY_ID)]);
                }
            }
            Message::StartColour(track) => {
                if let Overlay::TrackMenu { at, .. } = &self.overlay {
                    self.entry = String::new();
                    self.overlay = Overlay::Colour { track, at: *at };
                }
            }
            Message::ClipNameTyped(typed) => self.clip_name = typed,
            Message::ClipNameEntered(clip) => {
                let same = self.project.clip(clip).is_some_and(|found| found.called() == self.clip_name.trim());

                if !same {
                    let name = Some(self.clip_name.clone());
                    self.edit(None, Command::RenameClip { clip, name });
                    self.cache.clear();
                }
            }
            Message::EntryTyped(typed) => {
                self.entry = typed;
                self.entry_problem = None;
            }
            Message::EntryEntered => match self.overlay.clone() {
                Overlay::Rename { track, .. } => {
                    let name = self.entry.clone();
                    self.edit(None, Command::RenameTrack { track, name });
                    self.overlay = Overlay::None;
                }
                Overlay::RenameFx(spot, slot) => {
                    let name = self.entry.clone();
                    let wanted = match spot {
                        stockwin::Spot::Track(track) => Command::RenameFx { track, slot, name },
                        stockwin::Spot::Clip(clip) => Command::RenameClipFx { clip, slot, name },
                        stockwin::Spot::Master => Command::RenameMasterFx { slot, name },
                        stockwin::Spot::Monitor => Command::RenameMonitorFx { slot, name },
                    };
                    self.edit(None, wanted);
                    self.overlay = Overlay::None;
                }
                Overlay::Colour { track, .. } => {
                    if let Some(colour) = menus::colour_from_hex(&self.entry) {
                        self.edit(None, Command::SetTrackColour { track, colour: Some(colour) });
                        self.overlay = Overlay::None;
                    }
                }
                Overlay::TemplateName => {
                    let name = self.entry.clone();
                    self.save_template(&name);
                }
                Overlay::SaveName => {
                    let name = self.entry.clone();
                    self.save_named(&name);

                    if !self.dirty {
                        if let Some(pending) = self.after_saving.take() {
                            return self.go_on(pending);
                        }
                    }
                }
                _ => {}
            },
            Message::ColourPicked(track, colour) => {
                self.edit(None, Command::SetTrackColour { track, colour });
                self.overlay = Overlay::None;
            }
            Message::DuplicateTrack(track) => {
                self.overlay = Overlay::None;
                let height = self.heights.get(&track).copied();

                if let (Some(Outcome::Track(copy)), Some(height)) = (self.edit(None, Command::DuplicateTrack(track)), height) {
                    self.heights.insert(copy, height);
                }
            }
            Message::ToggleMixer => {
                self.mixer_open = !self.mixer_open;
                let _ = settings::save("mixer", if self.mixer_open { "open" } else { "closed" });
                match self.mixer_open {
                    false => {
                        if let Some(window) = self.mixer_window.take() {
                            return window::close(window);
                        }
                    }
                    true => return self.mixer_follows_the_song(),
                }
            }
            Message::MixerToItsOwnWindow => {
                self.overlay = Overlay::None;

                return self.mixer_to_its_own_window();
            }
            Message::MixerBackUnderTheSong => {
                self.overlay = Overlay::None;
                let _ = settings::save("mixer_alone", "no");

                if let Some(window) = self.mixer_window.take() {
                    return window::close(window);
                }
            }
            Message::MixerWindowOpened(window) => {
                self.mixer_window = Some(window);
                self.mixer_size = mixer::MIXER_WINDOW;
                self.focused = window;
                let _ = settings::save("mixer_alone", "yes");
            }
            Message::WindowFocused(window) => {
                if self.a_window_of_ours(window) || self.fx_window_at(window).is_some() || self.stock_at(window).is_some() {
                    self.focused = window;
                }
            }
            Message::WindowClosed(window) => {
                if self.stock_at(window).is_some() {
                    self.stocks.retain(|open| open.id != window);

                    if self.focused == window {
                        self.focused = self.main_window;
                    }

                    return window::close(window);
                }

                if !self.going && self.fx_window_at(window).is_some() {
                    self.fx_windows.retain(|fx| fx.id != window);

                    if self.focused == window {
                        self.focused = self.main_window;
                    }

                    return window::close(window);
                }
                match closing::window_closed(window, self.main_window, self.mixer_window, self.going) {
                    closing::Closing::Redock => {
                        self.mixer_window = None;
                        self.mixer_open = false;
                        let _ = settings::save("mixer", "closed");

                        return window::close(window);
                    }
                    closing::Closing::Quit => {
                        let next = self.ask_before(Pending::Quit);

                        if matches!(self.overlay, Overlay::ConfirmDiscard(_)) {
                            return Task::batch([next, window::gain_focus(self.main_window)]);
                        }

                        return next;
                    }
                    closing::Closing::Ignore => {}
                }
            }
            Message::MixerGrabbedStrip(index) => {
                self.mixer_drag = Some(index);
                self.mixer_over = Some(index);
            }
            Message::MixerOverStrip(index) => {
                if self.mixer_drag.is_some() {
                    self.mixer_over = Some(index);
                }
            }
            Message::MixerDroppedStrip => {
                let (Some(from), Some(to)) = (self.mixer_drag.take(), self.mixer_over.take()) else {
                    return Task::none();
                };

                if from == to {
                    return Task::none();
                }
                let Some(track) = self.project.tracks.get(from).map(|t| t.id) else {
                    return Task::none();
                };
                let parent = self.project.tracks.get(to).and_then(|t| t.parent);
                self.edit(None, Command::MoveTrack { track, to, parent });
            }
            Message::MixerGrabbed => self.resizing_mixer = true,
            Message::MixerDragged(pointer_y) => {
                let below = if self.status().is_some() { STATUS_HEIGHT + 1.0 } else { 0.0 };
                let tallest = (self.window.height - self.palette.top_bar_height - 1.0 - below).max(mixer::SHORTEST_MIXER);
                self.mixer_height = (self.window.height - below - pointer_y).clamp(mixer::SHORTEST_MIXER, tallest);
            }
            Message::MixerReleased => {
                self.resizing_mixer = false;

                if let Err(why) = settings::save("mixer_height", &self.mixer_height.round().to_string()) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::WheelOverFader(level, delta) => {
                let notches = match delta {
                    iced::mouse::ScrollDelta::Lines { y, .. } => y.signum() * (y != 0.0) as u8 as f32,
                    iced::mouse::ScrollDelta::Pixels { y, .. } => y / 50.0,
                };

                if notches != 0.0 {
                    match level {
                        mixer::Level::Track(track) => {
                            let now = self.project.tracks.iter().find(|t| t.id == track).map(|t| t.gain).unwrap_or(1.0);
                            let db = (mixer::db_from_gain(now) + notches * FADER_STEP_DB)
                                .clamp(mixer::SILENT_DB, mixer::LOUDEST_DB);
                            let gain = mixer::gain_from_db(db);
                            self.edit(Some(Run::TrackGain(track)), Command::SetTrackGain { track, gain });
                        }
                        mixer::Level::Master => {
                            let percent = (self.project.master * 100.0 + notches * MASTER_STEP_PERCENT)
                                .clamp(0.0, mixer::LOUDEST_MASTER_PERCENT);
                            self.edit(Some(Run::Master), Command::SetMasterGain(percent / 100.0));
                        }
                        mixer::Level::Clip(_) => {}
                    }
                }
            }
            Message::TrackGain(track, db) => {
                let gain = mixer::gain_from_db(db);
                let name = self.project.track(track).map(|found| found.name.clone()).unwrap_or_default();
                self.reading = Some(format!("{name}  {db:+.1} dB"));
                let target = loupe_engine::Target::TrackGain(track);
                match self.writing_to(target) {
                    Some(mode) => self.write_point(target, gain, mode),
                    None => {
                        self.edit(Some(Run::TrackGain(track)), Command::SetTrackGain { track, gain });
                    }
                }
            }
            Message::SetTool(_) if matches!(self.overlay, Overlay::Roll(_)) => {}
            Message::SetTool(tool) => {
                self.tool = tool;
                self.cache.clear();
            }
            Message::Refresh => {}
            Message::PaintMute { clip, muted } => self.mute_clips(self.affected_by(clip), muted),
            Message::SlideTake { clip, offset } => {
                let Some(found) = self.project.clip(clip) else { return Task::none() };
                let len = found.len;

                if found.offset as i64 != offset && offset >= 0 {
                    self.edit(Some(Run::Slide(clip)), Command::TrimClip { clip, offset: offset as Frames, len });
                }
            }
            Message::PaintDelete(clip) => self.delete_parts(self.affected_by(clip), Some(Run::Paint)),
            Message::EraseTake(clip) => self.delete_parts(vec![clip], None),
            Message::StretchClip { clip, start, len } => self.stretch_clip(clip, start, len),
            Message::Stretched { source, stretch, made } => self.stretched(source, stretch, made),
            Message::ChainName(spot, typed) => {
                self.chain_names.insert(spot, typed);
            }
            Message::SaveChain(spot) => self.save_chain(spot),
            Message::UseChain(spot, file) => self.use_chain(spot, file),
            Message::OpenMasterPlugins => {
                self.refresh_chains();
                self.plugin_filter.clear();
                self.plugin_highlight = 0;
                self.overlay = Overlay::MasterPlugins;

                return text_input::focus(plugins::FILTER_ID);
            }
            Message::AddMasterPlugin(which) => {
                if let Some(plugin) = self.found.get(which).cloned() {
                    let fx = loupe_engine::Fx {
                        mix: 1.0,
                        path: plugin.path.clone(),
                        index: plugin.index,
                        name: plugin.name.clone(),
                        bypassed: false,
                        state: Vec::new(),
                        record: false,
                    };
                    self.overlay = Overlay::None;
                    self.plugin_uses.reached_for(&plugin.name);
                    self.edit(None, Command::AddMasterFx(fx));
                }
            }
            Message::RemoveMasterPlugin(slot) => {
                self.edit(None, Command::RemoveMasterFx(slot));
            }
            Message::BypassMasterPlugin(slot) => {
                if let Some(bypassed) = self.project.master_fx.get(slot).map(|fx| !fx.bypassed) {
                    self.edit(None, Command::BypassMasterFx { slot, bypassed });
                }
            }
            Message::ShowMasterPlugin(slot) => self.open_master_window(slot),
            Message::OpenMonitorPlugins => {
                self.refresh_chains();
                self.plugin_filter.clear();
                self.plugin_highlight = 0;
                self.overlay = Overlay::MonitorPlugins;

                return text_input::focus(plugins::FILTER_ID);
            }
            Message::AddMonitorPlugin(which) => {
                if let Some(plugin) = self.found.get(which).cloned() {
                    let fx = loupe_engine::Fx {
                        mix: 1.0,
                        path: plugin.path.clone(),
                        index: plugin.index,
                        name: plugin.name.clone(),
                        bypassed: false,
                        state: Vec::new(),
                        record: false,
                    };
                    self.overlay = Overlay::None;
                    self.plugin_uses.reached_for(&plugin.name);
                    self.edit(None, Command::AddMonitorFx(fx));
                }
            }
            Message::RemoveMonitorPlugin(slot) => {
                self.edit(None, Command::RemoveMonitorFx(slot));
            }
            Message::BypassMonitorPlugin(slot) => {
                if let Some(bypassed) = self.project.monitor_fx.get(slot).map(|fx| !fx.bypassed) {
                    self.edit(None, Command::BypassMonitorFx { slot, bypassed });
                }
            }
            Message::ShowMonitorPlugin(slot) => self.open_monitor_window(slot),
            Message::MidiInputToggled(port) => self.toggle_midi_input(port),
            Message::ToggleSnap => {
                self.snap = !self.snap;

                if let Err(why) = settings::save("snap", if self.snap { "on" } else { "off" }) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::TrimClip { clip, start, offset, len } => {
                let trims = self.trims_following(clip, start, offset, len);

                if !trims.is_empty() {
                    self.transact(Some(Run::Trim(clip)), |project| {
                        let mut last = Outcome::Done;

                        for (clip, track, start, offset, len) in trims {
                            project.apply(Command::TrimClip { clip, offset, len })?;
                            last = project.apply(Command::MoveClip { clip, track, start })?;
                        }
                        Ok(last)
                    });
                }
            }
            Message::Slice { cuts, lane } => {
                let splits: Vec<(ClipId, Frames)> = cuts
                    .iter()
                    .filter_map(|(track, at)| self.project.track(*track).map(|track| (track, *at)))
                    .flat_map(|(track, at)| track.clips.iter().map(move |clip| (clip, at)))
                    .filter(|(clip, at)| *at > clip.start && *at < clip.end() && (lane.is_none() || clip.lane == lane))
                    .map(|(clip, at)| (clip.id, at))
                    .collect();

                if !splits.is_empty() {
                    self.transact(None, |project| {
                        for (clip, at) in splits {
                            project.apply(Command::SplitClip { clip, at })?;
                        }
                        Ok(Outcome::Done)
                    });
                }
                self.cache.clear();
            }
            Message::LevelPressed(level) => {
                let pressed_twice = self
                    .level_press
                    .is_some_and(|(last, at)| last == level && at.elapsed() < DOUBLE_CLICK);
                self.level_press = Some((level, Instant::now()));

                if pressed_twice {
                    let gain = match level {
                        mixer::Level::Master => Some(self.project.master),
                        mixer::Level::Track(track) => self.project.track(track).map(|track| track.gain),
                        mixer::Level::Clip(clip) => self.project.clip(clip).map(|clip| clip.gain),
                    };

                    if let Some(gain) = gain {
                        self.entry = if level == mixer::Level::Master {
                            mixer::percent_text(gain)
                        } else {
                            mixer::level_text(gain)
                        };
                        self.editing_level = Some(level);

                        return Task::batch([
                            text_input::focus(mixer::LEVEL_ENTRY_ID),
                            text_input::select_all(mixer::LEVEL_ENTRY_ID),
                        ]);
                    }
                }
            }
            Message::LevelEntered => {
                if self.editing_level == Some(mixer::Level::Master) {
                    self.editing_level = None;

                    if let Some(percent) = mixer::percent_from_typed(&self.entry) {
                        self.edit(None, Command::SetMasterGain(percent / 100.0));
                    }

                    return unfocus();
                }

                if let (Some(level), Some(db)) = (self.editing_level.take(), mixer::db_from_typed(&self.entry)) {
                    let fader = mixer::gain_from_db(db.clamp(mixer::SILENT_DB, mixer::LOUDEST_DB));
                    let command = match level {
                        mixer::Level::Master => return unfocus(),
                        mixer::Level::Track(track) => Command::SetTrackGain { track, gain: fader },
                        mixer::Level::Clip(clip) => {
                            let gain = 10f32.powf(db.clamp(timeline::MIN_GAIN_DB, timeline::MAX_GAIN_DB) / 20.0);
                            Command::SetClipGain { clip, gain }
                        }
                    };
                    self.edit(None, command);
                }

                return unfocus();
            }
            Message::MasterPercent(percent) => {
                self.reading = Some(format!("Master  {percent:.0}%"));
                let target = loupe_engine::Target::MasterGain;
                match self.writing_to(target) {
                    Some(mode) => self.write_point(target, percent / 100.0, mode),
                    None => {
                        self.edit(Some(Run::Master), Command::SetMasterGain(percent / 100.0));
                    }
                }
            }
            Message::ToggleMasterMute => {
                self.edit(None, Command::ToggleMasterMute);
            }
            Message::SetTrackHidden { track, hidden } => {
                self.overlay = Overlay::None;
                self.edit(None, Command::SetTrackHidden { track, hidden });

                if hidden {
                    let name = self.project.track(track).map(|found| found.name.clone()).unwrap_or_default();
                    self.notice = Some(format!("{name} is hidden. Bring it back from the mixer, or the View menu."));
                }
            }
            Message::NudgeTracks { down } => {
                if self.selection.is_empty() && self.chosen_tracks.is_empty() {
                    self.notice = Some("Select clips first, then Alt+Up or Alt+Down moves them a track.".into());
                    return Task::none();
                }

                if !self.selection.is_empty() {
                    self.nudge_clips(down);
                    return Task::none();
                }
                let mut order: Vec<usize> = self
                    .project
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, track)| self.chosen_tracks.contains(&track.id))
                    .map(|(at, _)| at)
                    .collect();

                if down {
                    order.reverse();
                }

                for at in order {
                    let Some(track) = self.project.tracks.get(at).map(|found| found.id) else {
                        continue;
                    };
                    let span = self.project.run_from(at);
                    let to = match down {
                        true => at + span + self.project.run_from(at + span),
                        false => self.project.tracks[..at].iter().rposition(|above| above.parent == self.project.track(track).and_then(|found| found.parent)).unwrap_or(0),
                    };
                    let parent = self.project.track(track).and_then(|found| found.parent);
                    self.edit(None, Command::MoveTrack { track, to, parent });
                }
                self.cache.clear();
            }
            Message::MoveTrack { track, to, parent } => {
                self.edit(None, Command::MoveTrack { track, to, parent });
                self.cache.clear();
            }
            Message::ChooseTrack { track, as_well } => {
                match as_well {
                    true if self.chosen_tracks.contains(&track) => {
                        self.chosen_tracks.remove(&track);
                    }
                    true => {
                        self.chosen_tracks.insert(track);
                    }
                    false => {
                        self.chosen_tracks.clear();
                        self.chosen_tracks.insert(track);
                    }
                }
                self.cache.clear();
            }
            Message::ScaleTrackHeights(by) => {
                let shortest = theme::MIN_TRACK_HEIGHT;
                let tallest = theme::MAX_TRACK_HEIGHT;
                let standard = self.palette.track_height;

                for track in &self.project.tracks {
                    let was = self.heights.get(&track.id).copied().unwrap_or(standard);
                    self.heights.insert(track.id, (was * by).clamp(shortest, tallest));
                }
                self.dirty = true;
                self.cache.clear();
            }
            Message::ShowHiddenTracks => {
                self.overlay = Overlay::None;
                let out_of_sight: Vec<TrackId> = self.project.tracks.iter().filter(|track| track.hidden).map(|track| track.id).collect();

                for track in out_of_sight {
                    self.edit(None, Command::SetTrackHidden { track, hidden: false });
                }
            }
            Message::ToggleCollapsed(track) => {
                self.edit(None, Command::ToggleCollapsed(track));
            }
            Message::SetTrackParent { track, parent } => {
                if matches!(self.overlay, Overlay::TrackMenu { .. }) {
                    self.overlay = Overlay::None;
                }
                self.edit(None, Command::SetTrackParent { track, parent });
            }
            Message::OpenRouting(track) => self.overlay = Overlay::Routing(track),
            Message::OpenPlugins(track) => {
                self.refresh_chains();
                self.plugin_filter.clear();
                self.plugin_highlight = 0;
                self.overlay = Overlay::Plugins(track);

                return text_input::focus(plugins::FILTER_ID);
            }
            Message::PluginFilter(typed) => {
                self.plugin_filter = typed;
                self.plugin_highlight = 0;
            }
            Message::PluginsFound(found) => {
                self.found = found;
                self.scanning = false;
            }
            Message::AddPlugin(track, which) => {
                if let Some(plugin) = self.found.get(which).cloned() {
                    let fx = loupe_engine::Fx {
                        mix: 1.0,
                        path: plugin.path.clone(),
                        index: plugin.index,
                        name: plugin.name.clone(),
                        bypassed: false,
                        state: Vec::new(),
                        record: self.rec_shown.contains(&track),
                    };
                    self.overlay = Overlay::None;
                    self.plugin_uses.reached_for(&plugin.name);
                    self.edit(None, Command::AddFx { track, fx });
                    let landed = self.project.track(track).map_or(0, |found| found.fx.len().saturating_sub(1));
                    self.open_plugin_window(track, landed);
                }
            }
            Message::RemovePlugin(track, slot) => {
                self.edit(None, Command::RemoveFx { track, slot });
            }
            Message::ShowPlugin(track, slot) => self.open_plugin_window(track, slot),
            Message::OpenClipPlugins(clip) => {
                self.refresh_chains();
                self.plugin_filter.clear();
                self.plugin_highlight = 0;
                self.overlay = Overlay::ClipPlugins(clip);

                return text_input::focus(plugins::FILTER_ID);
            }
            Message::AddClipPlugin(clip, which) => {
                if let Some(plugin) = self.found.get(which).cloned() {
                    let fx = loupe_engine::Fx {
                        mix: 1.0,
                        path: plugin.path.clone(),
                        index: plugin.index,
                        name: plugin.name.clone(),
                        bypassed: false,
                        state: Vec::new(),
                        record: false,
                    };
                    self.clip_name = self.project.clip(clip).map(|found| found.called().to_string()).unwrap_or_default();
                    self.overlay = Overlay::Clip(clip);
                    self.plugin_uses.reached_for(&plugin.name);
                    self.edit(None, Command::AddClipFx { clip, fx });
                }
            }
            Message::MoveClipPlugin(clip, slot, to) => {
                let most = self.project.clip(clip).map(|found| found.fx.len()).unwrap_or(0);

                if to < most && to != slot {
                    self.edit(None, Command::MoveClipFx { clip, slot, to });
                }
            }
            Message::ShowClipPlugin(clip, slot) => self.open_clip_plugin_window(clip, slot),
            Message::OpenKnobs(spot, slot) => {
                self.plugin_filter.clear();
                self.overlay = Overlay::Knobs(spot, slot);

                return text_input::focus(plugins::FILTER_ID);
            }
            Message::RemoveClipPlugin(clip, slot) => {
                self.edit(None, Command::RemoveClipFx { clip, slot });
            }
            Message::BypassClipPlugin(clip, slot) => {
                let bypassed = self
                    .project
                    .clip(clip)
                    .and_then(|found| found.fx.get(slot))
                    .map(|fx| !fx.bypassed)
                    .unwrap_or(false);
                self.edit(None, Command::BypassClipFx { clip, slot, bypassed });
            }
            Message::PutPoint { target, at, value } => {
                let point = loupe_engine::Point { at, value, shape: loupe_engine::Shape::Linear };
                self.edit(Some(Run::Point(target)), Command::PutPoint { target, point });
                self.read_point(target, at, value);
            }
            Message::DragPoint { target, which, at, value } => {
                let shape = self.project.envelope(target).and_then(|found| found.points.get(which)).map(|point| point.shape);
                let shape = shape.unwrap_or(loupe_engine::Shape::Linear);
                self.edit(Some(Run::Point(target)), Command::DropPoint { target, which });
                let point = loupe_engine::Point { at, value, shape };
                self.edit(Some(Run::Point(target)), Command::PutPoint { target, point });
                self.read_point(target, at, value);
            }
            Message::DropPoint { target, which } => {
                self.edit(None, Command::DropPoint { target, which });
            }
            Message::PointLetGo => {
                self.reading = None;
                self.run = None;
            }
            Message::PluginHighlight(step) => {
                let count = self.in_the_picker().len();

                if count > 0 {
                    let last = count - 1;
                    self.plugin_highlight = (self.plugin_highlight as i32 + step).clamp(0, last as i32) as usize;
                }
            }
            Message::Hint(words) => self.hint = words,
            Message::PluginChosen => {
                let picked = self.in_the_picker().get(self.plugin_highlight).copied();
                let next = match (picked, &self.overlay) {
                    (Some(which), Overlay::Plugins(track)) => Some(Message::AddPlugin(*track, which)),
                    (Some(which), Overlay::ClipPlugins(clip)) => Some(Message::AddClipPlugin(*clip, which)),
                    _ => None,
                };

                if let Some(next) = next {
                    return self.update(next);
                }
            }
            Message::OpenAutomation(target) => {
                self.overlay = Overlay::Automation(target);
            }
            Message::AddEnvelope(target) => {
                self.edit(None, Command::AddEnvelope { target });
            }
            Message::RemoveEnvelope(target) => {
                self.edit(None, Command::RemoveEnvelope { target });
            }
            Message::ArmEnvelope(target, mode) => {
                self.overlay = Overlay::None;
                self.writing = None;
                self.edit(None, Command::ArmEnvelope { target, mode });
            }
            Message::FxGrab(track, slot) => self.fx_drag = Some((track, slot, slot)),
            Message::FxOver(slot) => {
                if let Some((_, _, over)) = self.fx_drag.as_mut() {
                    *over = slot;
                }
            }
            Message::FxDrop => {
                if let Some((track, from, to)) = self.fx_drag.take() {
                    if from == to {
                        self.open_plugin_window(track, from);
                    } else {
                        self.edit(None, Command::MoveFx { track, slot: from, to });
                    }
                }
            }
            Message::FromStock(window, inner) => {
                self.focused = window;

                return self.handle(*inner);
            }
            Message::StockTurned(change) => {
                let changes = self.stock_mut().map(|window| window.turned(change)).unwrap_or_default();
                self.plugin_changed(changes);
            }
            Message::StockTold(told) => {
                let changes = self.stock_mut().map(|window| window.told(told)).unwrap_or_default();
                self.plugin_changed(changes);
            }
            Message::BypassPlugin(track, slot) => {
                let bypassed = self
                    .project
                    .tracks
                    .iter()
                    .find(|t| t.id == track)
                    .and_then(|t| t.fx.get(slot))
                    .map(|fx| !fx.bypassed)
                    .unwrap_or(false);
                self.edit(None, Command::BypassFx { track, slot, bypassed });
            }
            Message::BypassChain(spot) => {
                let turn = match spot {
                    stockwin::Spot::Track(track) => {
                        self.project.tracks.iter().find(|t| t.id == track).map(|t| Command::BypassChain { track, bypassed: t.fx_on })
                    }
                    stockwin::Spot::Master => Some(Command::BypassMasterChain { bypassed: self.project.master_fx_on }),
                    stockwin::Spot::Monitor => Some(Command::BypassMonitorChain { bypassed: self.project.monitor_fx_on }),
                    stockwin::Spot::Clip(_) => None,
                };

                if let Some(command) = turn {
                    self.edit(None, command);
                }
            }
            Message::BypassAllFx => {
                self.edit(None, Command::BypassAllFx { bypassed: self.project.all_fx_on });
            }
            Message::AddSend { from, to } => {
                self.edit(None, Command::AddSend { from, to });
            }
            Message::RemoveSend { from, to } => {
                self.edit(None, Command::RemoveSend { from, to });
            }
            Message::SendGain { from, to, gain } => {
                self.edit(Some(Run::Send(from, to)), Command::SetSendGain { from, to, gain });
            }
            Message::SendLevelPressed { from, to } => {
                let twice = self
                    .send_press
                    .is_some_and(|(last, at)| last == (from, to) && at.elapsed() < DOUBLE_CLICK);
                self.send_press = Some(((from, to), Instant::now()));

                if self.editing_send != Some((from, to)) {
                    self.editing_send = None;
                }

                if twice {
                    let gain = self
                        .project
                        .track(from)
                        .and_then(|track| track.sends.iter().find(|send| send.to == to))
                        .map(|send| send.gain);

                    if let Some(gain) = gain {
                        self.entry = mixer::level_text(gain);
                        self.editing_send = Some((from, to));

                        return Task::batch([
                            text_input::focus(routing::SEND_ENTRY_ID),
                            text_input::select_all(routing::SEND_ENTRY_ID),
                        ]);
                    }
                }
            }
            Message::SendLevelEntered => {
                if let (Some((from, to)), Some(gain)) = (self.editing_send.take(), routing::gain_from(&self.entry)) {
                    self.edit(None, Command::SetSendGain { from, to, gain });
                }

                return unfocus();
            }
            Message::SendPreFader { from, to, pre_fader } => {
                self.edit(None, Command::SetSendPreFader { from, to, pre_fader });
            }
            Message::SendSidechain { from, to, sidechain } => {
                self.edit(None, Command::SetSendSidechain { from, to, sidechain });
            }
            Message::TogglePool => {
                self.pool_open = !self.pool_open;
                self.overlay = Overlay::None;
                self.cache.clear();
            }
            Message::PlaceSource(index) => {
                if let Some(source) = self.project.sources.get(index).cloned() {
                    self.place(source);
                }
            }
            Message::OpenProject => {
                self.open_next_safely = self.wants_safe_open();

                return self.ask_to_open();
            }
            Message::OpenWithPluginsOff => {
                self.open_next_safely = true;

                return self.ask_to_open();
            }
            Message::PluginsBackOn => self.plugins_back_on(),
            Message::Discard => {
                if let Overlay::ConfirmDiscard(pending) = self.overlay.clone() {
                    return self.go_on(pending);
                }
            }
            Message::SaveFirst => return self.save_then_go_on(),
            Message::GoHome => return self.ask_before(Pending::Home),
            Message::NewBlank => return self.ask_before(Pending::New),
            Message::NewFromTemplate(template) => return self.ask_before(Pending::Template(template)),
            Message::AskDeleteTemplate(template) => self.overlay = Overlay::ConfirmDeleteTemplate(template),
            Message::DeleteTemplate => {
                if let Overlay::ConfirmDeleteTemplate(template) = self.overlay.clone() {
                    match std::fs::remove_file(&template) {
                        Ok(()) => self.templates = settings::templates(self.folder.as_deref()),
                        Err(why) => self.problem = Some(format!("Could not delete that template: {why}")),
                    }
                }
                self.overlay = Overlay::None;
            }
            Message::OpenRecent(project) => return self.ask_before(Pending::Recent(project)),
            Message::SaveAsTemplate => {
                self.overlay = Overlay::TemplateName;
                self.entry = self.path.as_deref().map(home::stem).unwrap_or_default();

                return Task::batch([text_input::focus(menus::ENTRY_ID), text_input::select_all(menus::ENTRY_ID)]);
            }
            Message::ProjectPicked(path) => {
                let safely = std::mem::take(&mut self.open_next_safely) || self.wants_safe_open();

                if let Some(path) = path {
                    return self.read_project(path, false, safely);
                }
            }
            Message::ProjectRead(path, as_template, safely, result) => {
                self.loading = self.loading.saturating_sub(1);
                self.opening = None;
                match result {
                    Ok(opened) => {
                        self.set_plugins_off(safely);
                        self.adopt(path, opened, as_template);

                        if let Some(original) = self.recovering.take() {
                            self.path = original;
                            self.dirty = true;
                            self.revision += 1;
                        }

                        return self.mixer_follows_the_song();
                    }
                    Err(why) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        self.problem = Some(format!("Could not open {name}: {why}"));
                    }
                }
            }
            Message::Save => {
                if self.overlay.is_a_menu() {
                    self.overlay = Overlay::None;
                }

                return self.save();
            }
            Message::SaveAs => {
                if self.overlay.is_a_menu() {
                    self.overlay = Overlay::None;
                }

                return self.save_as();
            }
            Message::SaveElsewhere => return self.save_elsewhere(),
            Message::OpenExport => {
                if !self.project.tracks.is_empty() {
                    self.overlay = Overlay::Export;
                }
            }
            Message::ExportSplit(split) => self.choose_export(|choices| choices.split = split),
            Message::ExportFormatChosen(format) => self.choose_export(|choices| choices.format = format),
            Message::ExportDither(dither) => self.choose_export(|choices| match choices.format.bits() {
                Some(16) => choices.dither_16 = dither,
                _ => choices.dither_24 = dither,
            }),
            Message::ExportNormaliseChosen(normalise) => self.choose_export(|choices| choices.normalise = normalise),
            Message::ExportRangeOnly(range_only) => self.export_range_only = range_only,
            Message::ExportElsewhere => return self.pick_export_folder(),
            Message::ExportFolderPicked(folder) => {
                if folder.is_some() {
                    self.export_elsewhere = folder;
                }
            }
            Message::StartExport => return self.start_export(),
            Message::Exported(result) => {
                self.exporting = false;
                self.export_began = None;
                match result {
                    Ok((folder, note)) => self.overlay = Overlay::Exported(folder, note),
                    Err(why) if why.contains(loupe_engine::STOPPED) => self.stop_export.store(false, Ordering::Relaxed),
                    Err(why) => self.problem = Some(format!("Could not export: {why}")),
                }
            }
            Message::SavePicked(path) => {
                if let Some(path) = path {
                    self.write_to(path);
                }
            }
            Message::ScaleDragged(scale) => {
                self.pending_scale = scale;
                self.scale_text = format_scale(scale);
            }
            Message::ScaleChosen => self.apply_scale(self.pending_scale),
            Message::ScaleTyped(typed) => {
                if typed.len() <= 4 && typed.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    self.scale_text = typed;
                }
            }
            Message::ScaleEntered => {
                let typed = self.scale_text.parse::<f64>().unwrap_or(self.scale);
                self.apply_scale(typed);

                return unfocus();
            }
            Message::ScaleReset => self.apply_scale(1.0),
            Message::PickFolder => {
                let start_in = settings::home_folder(self.folder.as_deref());

                return Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_title("Choose where the Loupe folder lives")
                            .set_directory(start_in)
                            .pick_folder()
                            .await
                            .map(|folder| folder.path().to_path_buf())
                    },
                    Message::FolderPicked,
                );
            }
            Message::FolderPicked(folder) => {
                if let Some(folder) = folder {
                    self.use_folder(Some(folder));
                }
            }
            Message::FolderReset => self.use_folder(None),
            Message::Autosave => return self.autosave(),
            Message::AutosaveDone(revision, result) => match result {
                Ok(_) => self.backed_up = self.backed_up.max(revision),
                Err(why) => self.problem = Some(format!("Could not autosave: {why}")),
            },
            Message::AutosaveTyped(typed) => {
                if settings::typed_number(&typed) {
                    self.autosave_text = typed;
                    self.autosave_problem = None;
                }
            }
            Message::AutosaveEntered => {
                match settings::autosave_minutes_from(&self.autosave_text) {
                    Ok(minutes) => {
                        self.autosave_minutes = minutes;
                        self.autosave_text = minutes.to_string();
                        self.autosave_problem = settings::save("autosave_minutes", &minutes.to_string()).err();
                    }
                    Err(why) => self.autosave_problem = Some(why),
                }

                return unfocus();
            }
            Message::KeptTyped(typed) => {
                if settings::typed_number(&typed) {
                    self.kept_text = typed;
                    self.autosave_problem = None;
                }
            }
            Message::KeptEntered => {
                match settings::backups_kept_from(&self.kept_text) {
                    Ok(kept) => {
                        self.backups_kept = kept;
                        self.kept_text = kept.to_string();
                        self.autosave_problem = settings::save("backups_kept", &kept.to_string()).err();
                    }
                    Err(why) => self.autosave_problem = Some(why),
                }

                return unfocus();
            }
            Message::Recover => return self.recover(),
            Message::SkipRecovery => self.skip_recovery(),
            Message::OpenVersions => self.overlay = Overlay::About,
            Message::CheckForUpdates => return self.check_for_updates(),
            Message::UpdateChecked(result) => {
                let quiet = std::mem::replace(&mut self.quiet_check, false);
                self.update_state = match result {
                    Err(_) if quiet => versions::UpdateState::Idle,
                    Ok(None) if quiet => versions::UpdateState::Idle,
                    Ok(Some(update)) => versions::UpdateState::Found(update),
                    Ok(None) => versions::UpdateState::Current,
                    Err(why) => versions::UpdateState::Failed(format!("Could not check for updates: {why}.")),
                };
            }
            Message::InstallUpdate => return self.install_update(),
            Message::UpdateLater => self.update_dismissed = true,
            Message::UsageToggled(on) => self.set_usage(on),
            Message::CrashNoteTyped(note) => self.crash_note = note,
            Message::SendCrashReport => return self.send_crash_report(),
            Message::CrashReportSent(result) => self.crash_report_sent(result),
            Message::SkipCrashReport => self.skip_crash_report(),
            Message::TurnFallenOff => self.settle_fallen(true),
            Message::LeaveFallenOn => self.settle_fallen(false),
            Message::CheckUpdatesOnStart(on) => {
                self.check_updates = on;

                if let Err(why) = settings::save("check_updates", if on { "on" } else { "off" }) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::UpdateDownloaded(result) => match result {
                Ok(setup) => return self.run_setup(setup),
                Err(why) => self.update_state = versions::UpdateState::Failed(format!("Could not download the update: {why}.")),
            },
            Message::SettingsTab(tab) => {
                self.settings_tab = tab;

                if tab == SettingsTab::Audio {
                    self.refresh_audio_lists();
                }
            }
            Message::AudioDriverChosen(driver) => {
                let chosen = Device { driver: Some(driver.0), output: None, ..self.audio.clone() };

                if chosen.driver.as_deref() == Some("ASIO") && chosen != self.audio {
                    self.audio = chosen;
                    let _ = settings::save("audio_driver", "ASIO");
                    let _ = settings::forget("audio_output");
                    self.refresh_audio_lists();
                    self.notice = Some("Now pick your ASIO device under Output.".into());

                    return Task::none();
                }

                return self.choose_audio(chosen);
            }
            Message::AudioOutputChosen(name) => {
                let output = (name != audio_settings::SYSTEM_OUTPUT).then_some(name);

                return self.choose_audio(Device { output, ..self.audio.clone() });
            }
            Message::AudioRateChosen(rate) => return self.choose_audio(Device { rate: rate.0, ..self.audio.clone() }),
            Message::AudioBufferChosen(buffer) => return self.choose_audio(Device { buffer: buffer.size, ..self.audio.clone() }),
            Message::Reopened(result) => self.reopened(result),
            Message::ToggleMetronome => {
                self.metronome = !self.metronome;
                self.engine.set_metronome(self.metronome);

                if let Err(why) = settings::save("metronome", if self.metronome { "on" } else { "off" }) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::RecordOffsetChosen(RecordOffset(ms)) => {
                self.record_offset_ms = ms;

                if let Err(why) = settings::save("record_offset", &ms.to_string()) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::PrerollChosen(CountIn(bars)) => {
                self.preroll_bars = bars;

                if let Err(why) = settings::save("preroll", &bars.to_string()) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::TogglePunch => {
                self.punch = !self.punch;

                if let Err(why) = settings::save("punch", if self.punch { "on" } else { "off" }) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
                self.notice = self.punch.then(|| "Punch is on: mark the part to redo on the ruler, then record.".to_string());
                self.cache.clear();
            }
            Message::CountInChosen(CountIn(bars)) => {
                self.count_in_bars = bars;

                if let Err(why) = settings::save("count_in", &bars.to_string()) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::FollowChosen(follow) => {
                self.follow = follow;

                if let Err(why) = settings::save("follow", follow.saved_as()) {
                    self.problem = Some(format!("Could not save settings: {why}"));
                }
            }
            Message::ThemeChosen(name) => return self.use_theme(name),
            Message::ThemeFontLoaded => self.cache.clear(),
            Message::ShowThemes => self.show_themes_folder(),
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let in_the_roll = matches!(self.overlay, Overlay::Roll(_));
        let typing_keys = self.typing_keys;
        let shortcuts = keyboard::on_key_press(if typing_keys { shortcut_while_typing } else { shortcut });
        let roll_keys = if in_the_roll { keyboard::on_key_press(transpose_key) } else { Subscription::none() };
        let window = iced::event::listen_with(|event, _status, from| match event {
            iced::Event::Window(window::Event::FileDropped(path)) => Some(Message::DroppedOn(from, path)),
            iced::Event::Window(window::Event::Resized(size)) => Some(Message::ResizedTo(from, size)),
            iced::Event::Window(window::Event::CloseRequested | window::Event::Closed) => Some(Message::WindowClosed(from)),
            iced::Event::Window(window::Event::Focused) => Some(Message::WindowFocused(from)),
            iced::Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => Some(Message::ModifiersChanged(modifiers)),
            _ => None,
        });
        let closing = window::close_events().map(Message::WindowClosed);
        let watching = self.exporting
            || self.copied.is_some()
            || self.input.is_some()
            || self.opening.is_some()
            || !self.stocks.is_empty()
            || self.plugins_opening
            || self.crash_sheet_due
            || self.meters_moving();
        let ticks = if self.playing || self.settle > 0 || watching {
            iced::time::every(Duration::from_millis(16)).map(|_| Message::Tick)
        } else {
            Subscription::none()
        };
        let following = iced::event::listen_with(|event, _status, window| match event {
            iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::PointerAt(window, position)),
            _ => None,
        });
        let mixer_drag = if self.resizing_mixer {
            iced::event::listen_with(|event, _status, _window| match event {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::MixerDragged(position.y)),
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(_)) => Some(Message::MixerReleased),
                _ => None,
            })
        } else {
            Subscription::none()
        };
        let picking = if matches!(self.overlay, Overlay::Plugins(_) | Overlay::ClipPlugins(_)) {
            keyboard::on_key_press(|key, _modifiers| match key {
                keyboard::Key::Named(keyboard::key::Named::ArrowDown) => Some(Message::PluginHighlight(1)),
                keyboard::Key::Named(keyboard::key::Named::ArrowUp) => Some(Message::PluginHighlight(-1)),
                keyboard::Key::Named(keyboard::key::Named::Enter) => Some(Message::PluginChosen),
                _ => None,
            })
        } else {
            Subscription::none()
        };
        let autosave = match self.autosave_minutes {
            0 => Subscription::none(),
            minutes => iced::time::every(Duration::from_secs(minutes as u64 * 60)).map(|_| Message::Autosave),
        };
        let typing = if matches!(self.overlay, Overlay::Roll(_)) || self.typing_keys {
            iced::event::listen_with(|event, status, _window| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Character(c), modifiers, .. })
                    if !modifiers.command() && status == iced::event::Status::Ignored =>
                {
                    piano_roll::typed_key(c.as_str()).map(|key| Message::TypedKey { key, down: true })
                }
                iced::Event::Keyboard(keyboard::Event::KeyReleased { key: keyboard::Key::Character(c), .. }) => {
                    piano_roll::typed_key(c.as_str()).map(|key| Message::TypedKey { key, down: false })
                }
                _ => None,
            })
        } else {
            Subscription::none()
        };
        let looking_around = iced::time::every(Duration::from_secs(1)).map(|_| Message::LookAround);
        let scripts_due = match self.script_tick() {
            None => Subscription::none(),
            Some(tick) => iced::time::every(tick).map(|_| Message::ScriptsDue),
        };
        let nudging = iced::event::listen_with(|event, _status, _window| match event {
            iced::Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(keyboard::key::Named::ArrowUp), modifiers, .. })
                if modifiers.alt() =>
            {
                Some(Message::NudgeTracks { down: false })
            }
            iced::Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(keyboard::key::Named::ArrowDown), modifiers, .. })
                if modifiers.alt() =>
            {
                Some(Message::NudgeTracks { down: true })
            }
            _ => None,
        });
        Subscription::batch([shortcuts, window, closing, ticks, mixer_drag, typing, autosave, picking, roll_keys, looking_around, following, scripts_due, nudging])
    }

    fn edit(&mut self, run: Option<Run>, command: Command) -> Option<Outcome> {
        self.transact(run, |project| project.apply(command))
    }

    fn keep_for_undo(&mut self, before: Project, run: Option<Run>) {
        if run.is_none() || run != self.run {
            self.undo.push(before);

            if self.undo.len() > UNDO_STEPS {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.run = run;
    }

    fn remember(&mut self, before: Project, run: Option<Run>) {
        self.keep_for_undo(before, run);
        self.dirty = true;
        self.revision += 1;
        self.engine.set_project(&self.project);
        self.cache.clear();
    }

    fn transact(
        &mut self,
        run: Option<Run>,
        change: impl FnOnce(&mut Project) -> Result<Outcome, CommandError>,
    ) -> Option<Outcome> {
        let a_new_step = run.is_none() || run != self.run;

        if a_new_step && self.plugin_edits_owed() {
            self.keep_plugin_edits_first();
        }
        self.keep_step(run, change)
    }

    pub(crate) fn keep_step(
        &mut self,
        run: Option<Run>,
        change: impl FnOnce(&mut Project) -> Result<Outcome, CommandError>,
    ) -> Option<Outcome> {
        let before = self.project.clone();
        match change(&mut self.project) {
            Ok(outcome) => {
                self.keep_for_undo(before, run);
                self.problem = None;
                self.notice = None;
                self.dirty = true;
                self.revision += 1;
                self.engine.set_project(&self.project);
                self.chains_if_changed();
                let timeline_looks_the_same = matches!(run, Some(Run::Master | Run::TrackGain(_)));

                if !timeline_looks_the_same {
                    self.cache.clear();
                }
                Some(outcome)
            }
            Err(_) => {
                self.project = before;
                None
            }
        }
    }

    fn changed(&mut self) {
        self.engine.set_project(&self.project);
        self.cache.clear();
        self.chains_if_changed();
    }

    fn chains_if_changed(&mut self) {
        let shape = self.fx_shape();

        if shape != self.fx_was && self.follow_chains() {
            self.fx_was = shape;
        }
    }

    pub(crate) fn gather_fx_state(&mut self) {
        if crate::touches::racks_must_stay(&self.engine) {
            return;
        }
        self.gather_fx_state_now();
    }

    pub(crate) fn gather_fx_state_now(&mut self) {
        let bare = self.project.master_fx.is_empty()
            && self.project.monitor_fx.is_empty()
            && self.project.tracks.iter().all(|track| track.fx.is_empty())
            && self.project.tracks.iter().flat_map(|track| track.clips.iter()).all(|clip| clip.fx.is_empty());

        if bare {
            return;
        }
        let Some(mut racks) = self.borrow_racks() else { return };
        let saved = racks.everything_saved();
        self.racks.keep(racks);

        for (track, slot, state) in saved.tracks {
            let _ = self.project.apply(Command::SetFxState { track, slot, state });
        }

        for (clip, slot, state) in saved.clips {
            let _ = self.project.apply(Command::SetClipFxState { clip, slot, state });
        }

        for (slot, state) in saved.master {
            let _ = self.project.apply(Command::SetMasterFxState { slot, state });
        }

        for (slot, state) in saved.monitor {
            let _ = self.project.apply(Command::SetMonitorFxState { slot, state });
        }
        self.hand_racks_over();
    }

    pub(crate) fn offline_racks(&self, project: &Project) -> Box<dyn Chains> {
        let mut racks: Box<dyn Chains> =
            Box::new(racks::Racks::new(self.engine.rate(), loupe_engine::EXPORT_BLOCK, racks::Peeks::default(), self.plugins_off.clone(), self.falls.clone()).away_from_the_audio_thread());
        racks.follow(project);
        racks
    }

    fn show_on_the_audio_thread(&mut self, which: Touched, named: Option<loupe_engine::WindowName>) -> bool {
        if !self.racks.is_out() || !crate::touches::racks_must_stay(&self.engine) {
            return false;
        }
        self.engine.show_plugin(loupe_engine::PluginWindow { which, named });
        true
    }

    fn borrow_racks(&mut self) -> Option<Box<dyn Chains>> {
        racks::borrow(&mut self.engine, &mut self.racks)
    }

    fn take_or_make_racks(&mut self) -> Option<Box<dyn Chains>> {
        racks::borrow_or_make(&mut self.engine, &mut self.racks, &self.peeks, &self.plugins_off, &self.falls)
    }

    fn lend_racks(&mut self, racks: Box<dyn Chains>) {
        racks::lend(&mut self.engine, &mut self.racks, racks)
    }

    fn hand_racks_over(&mut self) {
        if let Some(racks) = self.racks.take() {
            self.lend_racks(racks);
        }
        self.take_falls();
    }

    fn fx_label(&self, track: TrackId, slot: usize) -> String {
        let Some(found) = self.project.tracks.iter().find(|t| t.id == track) else {
            return String::new();
        };
        let Some(fx) = found.fx.get(slot) else {
            return String::new();
        };
        let same: Vec<usize> = found.fx.iter().enumerate().filter(|(_, other)| other.name == fx.name).map(|(at, _)| at).collect();
        let which = same.iter().position(|at| *at == slot).unwrap_or(0) + 1;
        match same.len() > 1 {
            true => format!("{} {which} — {}", fx.name, found.name),
            false => format!("{} — {}", fx.name, found.name),
        }
    }

    fn open_plugin_window(&mut self, track: TrackId, slot: usize) {
        if self.plugins_are_off() {
            self.problem = Some(safe_mode::PLUGINS_OFF_PROBLEM.into());
            return;
        }
        let Some(fx) = self.project.tracks.iter().find(|t| t.id == track).and_then(|t| t.fx.get(slot)).cloned() else {
            return;
        };
        let label = self.fx_label(track, slot);

        if !loupe_plugins::rack::is_built_in(&fx.path) {
            let seat = self.project.tracks.iter().position(|t| t.id == track).unwrap_or(0) as i64;
            let on = self.project.tracks.iter().find(|t| t.id == track).map(|t| t.name.clone()).unwrap_or_default();
            let named = loupe_engine::WindowName { track: on.clone(), seat, label: label.clone() };

            if self.show_on_the_audio_thread(Touched::Track(track, slot), Some(named)) {
                return;
            }

            if let Some(mut racks) = self.take_or_make_racks() {
                racks.follow(&self.project);
                let _ = racks.on_track(track, slot, &on, seat);
                let _ = racks.called(track, slot, &label);

                if let Err(why) = racks.show(track, slot) {
                    self.problem = Some(why);
                }
                self.plugins_opening = racks.still_opening();
                self.racks.keep(racks);
                self.hand_racks_over();
            } else {
                self.problem = Some("Loupe could not reach its plugins just now. Try again.".into());
            }

            return;
        }
        let values: Vec<f32> = fx.state.chunks_exact(4).map(|four| f32::from_le_bytes([four[0], four[1], four[2], four[3]])).collect();
        let peek = self.peek_at(racks::Spot::Track(track, slot));
        let rate = self.engine.rate() as f32;
        let bpm = self.project.bpm as f32;
        match stockwin::Window::open(stockwin::Spot::Track(track), slot, fx.index, &fx.name, &values, peek, rate, bpm) {
            Some(window) => {
                self.stocks_waiting.push(window);
            }
            None => self.problem = Some("Loupe has no window for that plugin".into()),
        }
    }
    pub(crate) fn peek_at(&self, spot: racks::Spot) -> racks::Peek {
        self.peeks.lock().ok().and_then(|held| held.get(&spot).cloned()).unwrap_or_default()
    }

    fn plugin_hosts(&self) -> Vec<u32> {
        self.peeks.lock().map(|held| held.values().filter_map(|peek| peek.host).collect()).unwrap_or_default()
    }

    pub(crate) fn open_clip_plugin_window(&mut self, clip: ClipId, slot: usize) {
        if self.plugins_are_off() {
            self.problem = Some(safe_mode::PLUGINS_OFF_PROBLEM.into());
            return;
        }
        let Some(fx) = self.project.clip(clip).and_then(|found| found.fx.get(slot)).cloned() else {
            return;
        };

        if !loupe_plugins::rack::is_built_in(&fx.path) {
            if self.show_on_the_audio_thread(Touched::Clip(clip, slot), None) {
                return;
            }

            if let Some(mut racks) = self.take_or_make_racks() {
                racks.follow(&self.project);

                if let Err(why) = racks.show_clip(clip, slot) {
                    self.problem = Some(why);
                }
                self.plugins_opening = racks.still_opening();
                self.racks.keep(racks);
                self.hand_racks_over();
            } else {
                self.problem = Some("Loupe could not reach its plugins just now. Try again.".into());
            }

            return;
        }
        let values: Vec<f32> = fx.state.chunks_exact(4).map(|four| f32::from_le_bytes([four[0], four[1], four[2], four[3]])).collect();
        let peek = self.peek_at(racks::Spot::Clip(clip, slot));
        let rate = self.engine.rate() as f32;
        let bpm = self.project.bpm as f32;
        let spot = stockwin::Spot::Clip(clip);
        match stockwin::Window::open(spot, slot, fx.index, &fx.name, &values, peek, rate, bpm) {
            Some(window) => {
                self.stocks_waiting.push(window);
            }
            None => self.problem = Some("Loupe has no window for that plugin".into()),
        }
    }

    fn plugin_changed(&mut self, changes: Vec<(usize, f32)>) {
        let Some(window) = self.stock_ref() else { return };
        let (spot, slot) = (window.spot, window.slot);

        if changes.is_empty() {
            return;
        }
        let mut state = match spot {
            stockwin::Spot::Track(track) => self
                .project
                .tracks
                .iter()
                .find(|t| t.id == track)
                .and_then(|t| t.fx.get(slot))
                .map(|fx| fx.state.clone())
                .unwrap_or_default(),
            stockwin::Spot::Clip(clip) => self
                .project
                .clip(clip)
                .and_then(|found| found.fx.get(slot))
                .map(|fx| fx.state.clone())
                .unwrap_or_default(),
            stockwin::Spot::Master => self.project.master_fx.get(slot).map(|fx| fx.state.clone()).unwrap_or_default(),
            stockwin::Spot::Monitor => self.project.monitor_fx.get(slot).map(|fx| fx.state.clone()).unwrap_or_default(),
        };

        for (knob, value) in &changes {
            match spot {
                stockwin::Spot::Track(track) => self.engine.tweak(track, slot, *knob, *value),
                stockwin::Spot::Clip(clip) => self.engine.tweak_clip(clip, slot, *knob, *value),
                stockwin::Spot::Master | stockwin::Spot::Monitor => {}
            }
            let at = knob * 4;

            if state.len() < at + 4 {
                state.resize(at + 4, 0);
            }
            state[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let _ = match spot {
            stockwin::Spot::Track(track) => self.project.apply(Command::SetFxState { track, slot, state }),
            stockwin::Spot::Clip(clip) => self.project.apply(Command::SetClipFxState { clip, slot, state }),
            stockwin::Spot::Master => self.project.apply(Command::SetMasterFxState { slot, state }),
            stockwin::Spot::Monitor => self.project.apply(Command::SetMonitorFxState { slot, state }),
        };
        self.dirty = true;
        self.revision += 1;
    }

    fn writing_to(&self, target: loupe_engine::Target) -> Option<loupe_engine::Mode> {
        if !self.playing {
            return None;
        }
        self.project.envelope(target).and_then(|shape| shape.armed)
    }

    pub(crate) fn write_point(&mut self, target: loupe_engine::Target, value: f32, mode: loupe_engine::Mode) {
        let at = self.playhead;
        let mut writer = self.writing.filter(|held| held.target == target);
        let before = self.project.clone();
        match self.project.envelopes.iter_mut().find(|shape| shape.target == target) {
            Some(shape) => match writer.as_mut() {
                Some(writer) => shape.go_on_writing(writer, at, value),
                None => writer = Some(shape.start_writing(mode, at, value)),
            },
            None => return,
        }
        self.writing = writer;
        self.remember(before, Some(Run::Point(target)));
    }

    pub(crate) fn keep_writing(&mut self) {
        let Some(writer) = self.writing else { return };

        if writer.mode != loupe_engine::Mode::Latch || !self.playing {
            return;
        }
        self.write_point(writer.target, writer.value, loupe_engine::Mode::Latch);
    }

    fn read_point(&mut self, target: loupe_engine::Target, at: Frames, value: f32) {
        let value = match self.project.envelope(target) {
            Some(shape) => value.clamp(shape.lowest, shape.highest),
            None => value,
        };
        self.reading = Some(readings::point_reading(&self.project, &self.knob_names, target, at, value));
    }

    pub(crate) fn stop_writing(&mut self) {
        let Some(writer) = self.writing.take() else { return };
        let at = self.playhead;
        let before = self.project.clone();

        if let Some(shape) = self.project.envelopes.iter_mut().find(|shape| shape.target == writer.target) {
            shape.stop_writing(&writer, at);
        }

        if writer.mode == loupe_engine::Mode::Latch {
            self.writing = Some(writer);
            return;
        }
        self.remember(before, None);
    }

    fn fx_shape(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.project.all_fx_on.hash(&mut hasher);
        self.project.master_fx_on.hash(&mut hasher);
        self.project.monitor_fx_on.hash(&mut hasher);

        for fx in self.project.master_fx.iter().chain(self.project.monitor_fx.iter()) {
            fx.path.hash(&mut hasher);
            fx.index.hash(&mut hasher);
            fx.bypassed.hash(&mut hasher);
            fx.mix.to_bits().hash(&mut hasher);

            if !loupe_plugins::rack::is_built_in(&fx.path) {
                fx.state.hash(&mut hasher);
            }
        }

        for track in &self.project.tracks {
            if track.fx.is_empty() {
                continue;
            }
            track.id.hash(&mut hasher);
            track.fx_on.hash(&mut hasher);

            for fx in &track.fx {
                fx.path.hash(&mut hasher);
                fx.index.hash(&mut hasher);
                fx.bypassed.hash(&mut hasher);

                if !loupe_plugins::rack::is_built_in(&fx.path) {
                    fx.state.hash(&mut hasher);
                }
            }
        }

        for clip in self.project.tracks.iter().flat_map(|track| track.clips.iter()) {
            if clip.fx.is_empty() {
                continue;
            }
            clip.id.hash(&mut hasher);
            clip.start.hash(&mut hasher);
            clip.offset.hash(&mut hasher);
            clip.len.hash(&mut hasher);
            clip.stretch.to_bits().hash(&mut hasher);
            clip.source.path.hash(&mut hasher);
            self.project.bpm.to_bits().hash(&mut hasher);

            for fx in &clip.fx {
                fx.path.hash(&mut hasher);
                fx.index.hash(&mut hasher);
                fx.bypassed.hash(&mut hasher);

                if !loupe_plugins::rack::is_built_in(&fx.path) {
                    fx.state.hash(&mut hasher);
                }
            }
        }
        hasher.finish()
    }

    fn follow_chains(&mut self) -> bool {
        let Some(mut racks) = self.take_or_make_racks() else {
            return false;
        };
        let troubles = racks.follow(&self.project);
        let _ = racks.plugins_touched();
        self.note_plugins_for_crashes();
        self.plugins_opening = racks.still_opening();
        self.read_peeks();

        if let Some(first) = troubles.first() {
            self.problem = Some(first.clone());
        }
        self.lend_racks(racks);
        self.take_falls();
        self.touches.forget();
        true
    }

    fn restored(&mut self) {
        self.run = None;
        self.dirty = true;
        self.revision += 1;
        self.forget_gone_clips();
        self.bpm = format_bpm(self.project.bpm);
        self.engine.set_project(&self.project);
        self.cache.clear();

        if self.follow_chains() {
            self.fx_was = self.fx_shape();
        }
    }

    fn input_choice(&self) -> InputChoice {
        match (self.practice_input, &self.input_name) {
            (true, _) => InputChoice::Practice,
            (false, Some(name)) => InputChoice::Named(name.clone()),
            (false, None) => InputChoice::SystemDefault,
        }
    }

    pub(crate) fn armed_audio_tracks(&self) -> Vec<TrackId> {
        self.project.tracks.iter().filter(|track| self.armed.contains(&track.id) && !track.records_notes).map(|track| track.id).collect()
    }

    pub(crate) fn listen_if_armed(&mut self) {
        let heard = self.armed_audio_tracks();

        if heard.is_empty() {
            self.engine.hear_on(&[]);
            self.engine.stop_hearing();
            self.input = None;
            self.input_peaks.clear();

            return;
        }
        let rolling = self.recording.is_some();
        let through = self.hear_input.wants_input(true, rolling);
        self.engine.hear_on(if through { &heard } else { &[] });

        if self.input.is_some() {
            return;
        }
        match Input::open(self.input_choice()) {
            Ok(mut input) => {
                self.engine.hear(&mut input);
                self.input = Some(input);
            }
            Err(why) => {
                self.armed.clear();
                self.problem = Some(format!("Could not open the recording input: {why}"));
            }
        }
    }

    fn use_folder(&mut self, chosen: Option<PathBuf>) {
        let saved = match &chosen {
            Some(folder) => settings::save("folder", &folder.display().to_string()),
            None => settings::forget("folder"),
        };
        self.folder = chosen;
        let made = settings::make_folders(self.folder.as_deref());
        loupe_plugins::presets::keep_in(settings::presets_folder(self.folder.as_deref()));
        loupe_plugins::chrome::wear(self.palette.chrome());
        self.problem = saved.and(made).err().map(|why| format!("Could not set the Loupe folder: {why}"));
    }

    fn apply_scale(&mut self, wanted: f64) {
        let scale = settings::clamp_scale(wanted);
        let resize = (self.scale / scale) as f32;
        self.window = Size::new(self.window.width * resize, self.window.height * resize);
        self.scale = scale;
        self.pending_scale = scale;
        self.scale_text = format_scale(scale);
        self.pixels_per_point = pointer::pixels_per_point(scale);
        self.cache.clear();

        if let Err(why) = settings::save("scale", &format_scale(scale)) {
            self.problem = Some(format!("Could not save settings: {why}"));
        }
    }

    fn canvas_width(&self) -> f32 {
        let beside = if self.pool_open { pool::POOL_WIDTH + 1.0 } else { 0.0 };
        (self.window.width - beside).max(self.palette.header_width + 1.0)
    }

    fn show_whole_song(&mut self) {
        let seconds = self.project.length() as f64 / self.project.rate.max(1) as f64;
        let room = (self.canvas_width() - self.palette.header_width - 48.0).max(100.0) as f64;
        self.view.zoom = if seconds > 0.0 {
            (room / seconds).clamp(timeline::MIN_ZOOM, View::max_zoom(self.project.rate))
        } else {
            EMPTY_SONG_ZOOM
        };
        self.view.scroll = 0.0;
        self.cache.clear();
    }

    fn stop_playing(&mut self) {
        self.engine.stop();
        self.playing = false;
        self.happened(scripting::Event::Stop);
        self.settle = SETTLE_TICKS;
        self.writing = None;
    }

    fn start_playing(&mut self) {
        if let Some((from, _)) = self.loop_range {
            self.seek(from);
        }
        self.play_from = self.playhead;
        self.engine.play();
        self.playing = true;
        self.start_meters_afresh();
        self.happened(scripting::Event::Play);
    }

    fn set_loop(&mut self, range: LoopRange) {
        self.loop_range = range;
        self.engine.set_loop(range);
    }

    fn seek(&mut self, to: Frames) {
        if self.recording.is_some() {
            return;
        }
        self.engine.seek(to);
        self.playhead = to;
        self.cache.clear();
    }

    fn import(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        let rate = self.project.rate;
        self.loading += paths.len();

        if !paths.is_empty() {
            self.problem = None;
            self.screen = Screen::Song;
        }
        Task::batch(paths.into_iter().map(|path| {
            let already_here = self.project.sources.iter().find(|kept| kept.path == path && !kept.frames.is_empty());

            if let Some(source) = already_here {
                return Task::done(Message::Loaded(path, Ok(source.clone())));
            }
            let (done, loaded) = oneshot::channel();
            let file = path.clone();
            std::thread::spawn(move || {
                let _ = done.send(Source::load(&file, rate).map(Arc::new));
            });
            Task::perform(
                async move {
                    loaded.await.unwrap_or_else(|_| Err("the import stopped unexpectedly".into()))
                },
                move |result| Message::Loaded(path.clone(), result),
            )
        }))
    }

    fn take_aim(&mut self) {
        let at = crate::pointer::where_it_is_now(self.scale).unwrap_or(self.pointer);
        let taken = self.aim.as_ref().map_or(0, |held| held.taken);
        self.aim = Some(Aim { at, taken });
    }

    fn aimed_at(&mut self) -> Option<(Option<TrackId>, Frames)> {
        let aim = self.aim.as_mut()?;
        let at = aim.at;
        let down = aim.taken;
        aim.taken += 1;
        let (track, start) = self.dropped_onto(at)?;
        Some((self.below(track, down), start))
    }

    fn place(&mut self, source: Arc<Source>) {
        let first = self.project.tracks.is_empty();
        let aimed = self.aimed_at();
        let start = aimed.map_or(self.playhead, |(_, at)| at);
        let onto = aimed.and_then(|(track, _)| track);
        let name = source.name.clone();
        let placed = self.transact(None, |project| {
            let track = match onto {
                Some(track) => track,
                None => match project.apply(Command::AddTrack { name })? {
                    Outcome::Track(made) => made,
                    _ => return Err(CommandError::NoSuchTrack),
                },
            };
            project.apply(Command::AddClip { track, source, start })
        });

        if let Some(Outcome::Clip(clip)) = placed {
            self.choose([clip]);

            if first {
                self.show_whole_song();
            }
        }
    }

    fn split_targets(&self) -> Vec<ClipId> {
        let under = |clip: &&loupe_engine::Clip| self.playhead > clip.start && self.playhead < clip.end();
        match self.selected {
            Some(id) => self.project.clip(id).filter(under).map(|c| c.id).into_iter().collect(),
            None => self.project.clips().filter(under).map(|c| c.id).collect(),
        }
    }

    fn split(&mut self) {
        let targets = self.split_targets();

        if targets.is_empty() {
            return;
        }
        let at = self.playhead;
        let reselect = self.selected.is_some();
        let made = self.transact(None, |project| {
            let mut last = Outcome::Done;

            for clip in targets {
                last = project.apply(Command::SplitClip { clip, at })?;
            }
            Ok(last)
        });

        if let (true, Some(Outcome::Clip(right))) = (reselect, made) {
            self.choose([right]);
        }
    }

    fn follow(&mut self, was: Frames) {
        if !self.playing {
            return;
        }
        let rate = self.project.rate.max(1) as f64;
        let at = self.playhead as f64 / rate;
        let sight = following::Sight { scroll: self.view.scroll, zoom: self.view.zoom, width: (self.canvas_width() - self.palette.header_width) as f64 };
        let endless = self.recording.as_ref().is_some_and(|recording| recording.looping.is_none());
        let loop_range = self.loop_range.map(|(from, to)| (from as f64 / rate, to as f64 / rate));
        let round = following::round_at(at, loop_range, self.project.length() as f64 / rate, endless);
        let scroll = self.follow.scroll(sight, was as f64 / rate, at, round);

        if scroll != self.view.scroll {
            self.view.scroll = scroll;
            self.cache.clear();
        }
    }

    fn view_of(&self, window: window::Id) -> Element<'_, Message> {
        if let Some(open) = self.stock_at(window) {
            return self.stock_window_view(open);
        }

        if let Some(fx) = self.fx_window_at(window) {
            return self.fx_window_view(fx.spot);
        }

        if window == self.main_window {
            return self.view();
        }

        if self.mixer_window != Some(window) {
            return self.closing_window_view();
        }
        match self.overlay_is_in(window) {
            true => stack![self.mixer_alone(), self.overlay()].into(),
            false => self.mixer_alone(),
        }
    }

    fn title_of(&self, window: window::Id) -> String {
        if let Some(open) = self.stock_at(window) {
            return open.editor.name.clone();
        }

        if let Some(fx) = self.fx_window_at(window) {
            return format!("FX — {}", self.chain_name(fx.spot));
        }
        match self.mixer_window == Some(window) {
            true => "Mixer".to_string(),
            false => self.title(),
        }
    }

    fn silence_the_interface(&mut self) {
        self.engine.stop();
        std::thread::sleep(FADE_BEFORE_CLOSING_THE_OUTPUT);
        self.engine.stop_hearing();
        self.input = None;
        self.engine.close_output();
    }

    fn shut_down(&mut self) -> Task<Message> {
        self.silence_the_interface();
        self.going = true;
        self.overlay = Overlay::None;
        let mixer = self.mixer_window.take();
        let mut leaving: Vec<Task<Message>> = self.fx_windows.drain(..).map(|fx| window::close(fx.id)).collect();
        leaving.extend(self.stocks.drain(..).map(|open| window::close(open.id)));
        leaving.extend(closing::tear_down(self.main_window, mixer).into_iter().map(window::close));
        leaving.push(iced::exit());
        Task::batch(leaving)
    }

    fn ask_before(&mut self, pending: Pending) -> Task<Message> {
        self.look_for_touches_before_leaving();
        match closing::ask_first(self.dirty, self.project.tracks.len(), pending) {
            closing::Next::Ask(pending) => {
                self.overlay = Overlay::ConfirmDiscard(pending);
                Task::none()
            }
            closing::Next::GoAhead(pending) => self.go_on(pending),
        }
    }

    fn go_on(&mut self, pending: Pending) -> Task<Message> {
        self.overlay = Overlay::None;
        match pending {
            Pending::Open => self.pick_project(),
            Pending::Home => {
                self.go_home();
                Task::none()
            }
            Pending::Quit => self.shut_down(),
            Pending::New => self.new_blank(),
            Pending::Template(template) => self.read_project(template, true, self.wants_safe_open()),
            Pending::Recent(project) | Pending::Dropped(project) => {
                self.read_project(project, false, self.wants_safe_open())
            }
        }
    }

    fn new_blank(&mut self) -> Task<Message> {
        self.set_plugins_off(false);
        self.replace_project(Project::new(self.project.rate), HashMap::new());
        self.overlay = Overlay::None;
        self.screen = Screen::Song;
        self.mixer_follows_the_song()
    }

    fn save_then_go_on(&mut self) -> Task<Message> {
        let Overlay::ConfirmDiscard(pending) = self.overlay.clone() else {
            return Task::none();
        };
        match closing::save_before(self.path.clone()) {
            closing::Saving::WriteTo(song) => {
                self.write_to(song);
                match closing::after_saving(self.dirty, pending) {
                    closing::Saved::GoOn(pending) => self.go_on(pending),
                    closing::Saved::ShowWhyNot => {
                        self.overlay = Overlay::None;
                        Task::none()
                    }
                }
            }
            closing::Saving::AskForAName => {
                self.after_saving = Some(pending);
                self.save_as()
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let overlay = match self.overlay_is_in(self.main_window) {
            true => self.overlay(),
            false => Space::new(0, 0).into(),
        };

        if self.screen == Screen::Home {
            return stack![self.home(), overlay, self.opening_layer()].into();
        }
        let timeline = canvas(Timeline {
            knobs: &self.knob_names,
            project: &self.project,
            palette: &self.palette,
            view: self.view,
            heights: &self.heights,
            selected: self.selected,
            selection: &self.selection,
            playhead: self.playhead,
            loop_range: self.loop_range,
            punch: self.punch,
            tool: self.tool,
            snap: self.snap,
            vertical_drag: self.vertical_drag,
            hinting: self.hint,
            armed: &self.armed,
            recording_from: self.recording.as_ref().map(|recording| recording.from),
            taking_shape: &self.taking_shape,
            chosen_tracks: &self.chosen_tracks,
            track_meters: &self.track_meters,
            opening: self.opening.is_some(),
            width: self.canvas_width(),
            cache: &self.cache,
            at: &self.canvas_at,
            pixels_per_point: self.pixels_per_point,
        })
        .width(Length::Fill)
        .height(Length::Fill);

        let palette = self.palette;
        let middle = match (self.pool_open, palette.all_audio) {
            (false, _) => row![timeline],
            (true, Side::Right) => row![timeline, upright_rule(palette), self.pool()],
            (true, Side::Left) => row![self.pool(), upright_rule(palette), timeline],
        };
        let mut song = column![self.transport(), rule(palette)];

        if let Some(banner) = self.audio_banner() {
            song = song.push(banner).push(rule(palette));
        }

        if let Some(banner) = self.safe_banner() {
            song = song.push(banner).push(rule(palette));
        }
        let lid = container(Space::new(Length::Fill, 8)).style(move |_| palette.shadow_below(0.8));
        song = song.push(stack![middle.height(Length::Fill), lid]);

        if self.mixer_open && self.mixer_window.is_none() {
            song = song.push(rule(palette)).push(self.mixer());
        }

        if let Some(status) = self.status() {
            song = song.push(rule(palette)).push(status);
        }
        stack![song, self.overlay(), self.opening_layer(), self.exporting_layer()].into()
    }

    fn opening_layer(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let Some((name, since)) = &self.opening else {
            return Space::new(0, 0).into();
        };
        let notice = column![
            canvas(spinner::Spinner { palette: &self.palette, since: *since }).width(44).height(44),
            text(format!("Opening {name}")).size(14).font(palette.medium),
        ]
        .spacing(16)
        .align_x(Alignment::Center);
        let card = container(notice).padding([26, 40]).style(move |_| palette.sheet());
        iced::widget::opaque(iced::widget::center(card).style(move |_| palette.backdrop()))
    }

    fn exporting_layer(&self) -> Element<'_, Message> {
        let palette = self.palette;

        if !self.exporting {
            return Space::new(0, 0).into();
        }
        let done = self.export_progress.load(Ordering::Relaxed) as f32 / EXPORT_PROGRESS_STEPS as f32;
        let spent = self.export_began.map(|began| began.elapsed()).unwrap_or_default();
        let (minutes, seconds) = (spent.as_secs() / 60, spent.as_secs() % 60);
        let notice = column![
            text("Exporting").size(15).font(palette.medium),
            progress_bar(0.0..=1.0, done).width(300).height(8),
            text(format!("{:.0}%", done * 100.0)).size(13).font(palette.mono).color(palette.text_dim),
            text(format!("{minutes}:{seconds:02}")).size(12).font(palette.mono).color(palette.text_dim),
            button(text(if self.stop_export.load(Ordering::Relaxed) { "Stopping…" } else { "Stop" }).size(13).font(palette.medium))
                .padding([7, 18])
                .style(move |_, status| palette.outlined(status))
                .on_press_maybe((!self.stop_export.load(Ordering::Relaxed)).then_some(Message::StopExport)),
        ]
        .spacing(14)
        .align_x(Alignment::Center);
        let card = container(notice).padding([28, 40]).style(move |_| palette.sheet());
        iced::widget::opaque(iced::widget::center(card).style(move |_| palette.backdrop()))
    }

    pub(crate) fn file_button(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let file_menu_open = self.overlay == Overlay::FileMenu;
        button(
            row![text("File").size(13).font(palette.medium), icon("chevron-down", 12.0)]
                .spacing(5)
                .align_y(Alignment::Center),
        )
        .padding([6, 10])
        .style(move |_, status| palette.toggled(file_menu_open, status))
        .on_press(Message::OpenFileMenu)
        .into()
    }

    pub(crate) fn view_button(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let view_menu_open = self.overlay == Overlay::ViewMenu;
        button(text("View").size(13).font(palette.medium))
            .padding([6, 10])
            .style(move |_, status| palette.toggled(view_menu_open, status))
            .on_press(Message::OpenViewMenu)
            .into()
    }

    pub(crate) fn help_button(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let help_menu_open = self.overlay == Overlay::HelpMenu;
        button(text("Help").size(13).font(palette.medium))
            .padding([6, 10])
            .style(move |_, status| palette.toggled(help_menu_open, status))
            .on_press(Message::OpenHelpMenu)
            .into()
    }

    fn monitor_lag(&self) -> Option<String> {
        let frames = self.engine.monitor_lag();

        if frames == 0 {
            return None;
        }
        Some(format!("{:.1} ms", milliseconds_of(frames, self.engine.rate())))
    }

    fn transport(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let seconds = self.playhead as f64 / self.project.rate as f64;
        let position = readings::bar_beat(self.playhead, self.project.rate, self.project.bpm);
        let clock = format!(
            "{}:{:02}.{:03}",
            (seconds / 60.0) as u64,
            seconds as u64 % 60,
            (seconds.fract() * 1000.0) as u64
        );

        let play = button(
            container(icon(if self.playing { "pause" } else { "play" }, 14.0)).center(32),
        )
        .padding(0)
        .style(move |_, status| palette.solid(status))
        .on_press(Message::TogglePlay);

        let recording = self.recording.is_some();
        let record = button(container(container(Space::new(11, 11)).style(move |_| palette.record_mark(recording))).center(30))
            .padding(0)
            .style(move |_, status| palette.record(recording, status))
            .on_press(Message::ToggleRecord);

        let metronome_on = self.metronome;
        let metronome = button(container(icon("metronome", 15.0)).center(30))
            .padding(0)
            .style(move |_, status| palette.toggled(metronome_on, status))
            .on_press(Message::ToggleMetronome);
        let snap_on = self.snap;
        let snap = button(container(icon("magnet", 15.0)).center(30))
            .padding(0)
            .style(move |_, status| palette.toggled(snap_on, status))
            .on_press(Message::ToggleSnap);
        let punch_on = self.punch;
        let punch = button(container(text("Punch").size(11.5).font(palette.medium)).center_y(30).padding([0, 8]))
            .padding(0)
            .style(move |_, status| palette.toggled(punch_on, status))
            .on_press(Message::TogglePunch);
        let typing_on = self.typing_keys;
        let typing_keys = button(container(icon("keyboard-music", 15.0)).center(30))
            .padding(0)
            .style(move |_, status| palette.toggled(typing_on, status))
            .on_press(Message::ToggleTypingKeys);
        let lag = self.monitor_lag().map(|shown| {
            hinted(
                text(shown).size(11.5).font(palette.mono).color(palette.text_dim),
                "How far behind you hear yourself while monitoring, through the Rec plugins on the armed track and the monitoring chain",
            )
        });
        let record = row![
            hinted(record, "Record onto every armed track. Ctrl+R does the same."),
            hinted(punch, "Punch: record only inside the part marked on the ruler, replacing what was there."),
            hinted(metronome, "The click you record to. Ctrl+M turns it on and off."),
            hinted(snap, "Snap: clips you drag land on the grid. Hold Alt while dragging to place freely."),
            hinted(typing_keys, "Play notes with your letter keys: the Z row is the lower octave, the Q row the upper. Ctrl+T turns it on and off."),
        ]
        .push_maybe(lag)
        .spacing(8)
        .align_y(Alignment::Center);

        let all_off = !self.project.all_fx_on;
        let all_fx = button(container(text(if all_off { "FX off" } else { "FX" }).size(11.5).font(palette.medium)).center_y(30).padding([0, 8]))
            .padding(0)
            .style(move |_, status| palette.toggled(all_off, status))
            .on_press(Message::BypassAllFx);

        let tempo = text_input("", &self.bpm)
            .on_input(Message::BpmTyped)
            .on_submit(Message::BpmEntered)
            .font(palette.mono)
            .size(13)
            .padding([5, 8])
            .width(46)
            .style(move |_, status| palette.field(status));

        let mixer_open = self.mixer_open;

        let scripts_menu_open = self.overlay == Overlay::ScriptsMenu;
        let scripts = button(text("Scripts").size(13).font(palette.medium))
            .padding([6, 10])
            .style(move |_, status| palette.toggled(scripts_menu_open, status))
            .on_press(Message::OpenScriptsMenu);

        let mixer = button(container(icon("sliders-vertical", 15.0)).center(30))
            .padding(0)
            .style(move |_, status| palette.toggled(mixer_open, status))
            .on_press(Message::ToggleMixer);

        let master = row![
            text("Master").size(11).font(palette.medium).color(palette.text_dim),
            canvas(knob::Knob {
                palette: &self.palette,
                value: self.project.master * 100.0,
                lowest: 0.0,
                highest: mixer::LOUDEST_MASTER_PERCENT,
                resting: 100.0,
                step: MASTER_STEP_PERCENT,
                pixels_per_point: self.pixels_per_point,
                centred: false,
                on_turn: Box::new(Message::MasterPercent),
            })
            .width(30)
            .height(30),
            container(self.level_readout(mixer::Level::Master, self.project.master)).width(44),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let history = row![
            icon_button(palette, "undo-2", (!self.undo.is_empty()).then_some(Message::Undo)),
            icon_button(palette, "redo-2", (!self.redo.is_empty()).then_some(Message::Redo)),
        ]
        .spacing(2);

        let import = button(
            row![icon("folder-open", 14.0), text("Import").size(13).font(palette.medium)]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .padding([7, 14])
        .style(move |_, status| palette.outlined(status))
        .on_press(Message::Import);

        let tempo = row![text("BPM").size(11).font(palette.medium).color(palette.text_dim), tempo]
            .spacing(8)
            .align_y(Alignment::Center);
        let mut pieces: Vec<(BarItem, Element<'_, Message>)> = vec![
            (BarItem::ToStart, icon_button(palette, "skip-back", Some(Message::ToStart))),
            (BarItem::Play, play.into()),
            (BarItem::Record, record.into()),
            (BarItem::AllFx, all_fx.into()),
            (BarItem::Position, text(position).size(13).font(palette.mono).width(52).into()),
            (BarItem::Clock, text(clock).size(13).font(palette.mono).color(palette.text_dim).width(84).into()),
            (BarItem::Tempo, tempo.into()),
            (BarItem::Master, master.into()),
            (BarItem::History, history.into()),
            (BarItem::Mixer, mixer.into()),
            (BarItem::Settings, icon_button(palette, "settings", Some(Message::OpenSettings))),
            (BarItem::Import, import.into()),
        ];
        let mut bar = row![self.file_button(), scripts, self.view_button(), self.help_button(), Space::with_width(6)].spacing(8).align_y(Alignment::Center);

        for item in palette.top_bar_items() {
            let piece = match item {
                BarItem::Gap => Some(horizontal_space().into()),
                BarItem::Space => Some(Space::with_width(10).into()),
                _ => pieces.iter().position(|(kind, _)| *kind == item).map(|at| pieces.swap_remove(at).1),
            };
            let piece = piece.map(|piece| match hint_for(item) {
                Some(words) => hinted(piece, words),
                None => piece,
            });
            bar = bar.push_maybe(piece);
        }
        container(bar)
        .padding([0, 16])
        .height(palette.top_bar_height)
        .align_y(Alignment::Center)
        .style(move |_| palette.top_bar())
        .into()
    }

    fn settings_sheet(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let scale = column![
            text("Interface scale").size(13).font(palette.medium),
            text("Makes everything in the window larger or smaller. 1 is the normal size.")
                .size(12)
                .color(palette.text_dim),
            row![
                slider(MIN_SCALE..=MAX_SCALE, self.pending_scale, Message::ScaleDragged)
                    .step(0.05)
                    .on_release(Message::ScaleChosen)
                    .style(move |_, status| palette.slider(status)),
                text_input("", &self.scale_text)
                    .on_input(Message::ScaleTyped)
                    .on_submit(Message::ScaleEntered)
                    .font(palette.mono)
                    .size(13)
                    .padding([5, 8])
                    .width(60)
                    .style(move |_, status| palette.field(status)),
                button(text("Reset").size(12.5).font(palette.medium))
                    .padding([6, 12])
                    .style(move |_, status| palette.outlined(status))
                    .on_press_maybe((self.scale != 1.0).then_some(Message::ScaleReset)),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(8);

        let follow = column![
            text("Follow the playhead").size(13).font(palette.medium),
            text("Smooth keeps the playhead in the middle and slides the song under it. Page turns a whole page when the playhead reaches the right edge.")
                .size(12)
                .color(palette.text_dim),
            theme::picker(palette, following::Follow::ALL, Some(self.follow), Message::FollowChosen).width(160),
            text("Drag straight up or down").size(13).font(palette.medium),
            text("Hold this key while dragging clips to move them to another track without sliding them in time. Alt+Up and Alt+Down move selected clips one track.")
                .size(12)
                .color(palette.text_dim),
            theme::picker(palette, settings::VerticalDrag::ALL, Some(self.vertical_drag), Message::VerticalDragChosen).width(160),
        ]
        .spacing(8);

        let home = settings::home_folder(self.folder.as_deref());
        let folder = column![
            text("Loupe folder").size(13).font(palette.medium),
            text("Projects and templates live here by default. You can still save anywhere.")
                .size(12)
                .color(palette.text_dim),
            row![
                text(home.display().to_string()).size(12).font(palette.mono).width(Length::Fill),
                button(text("Change…").size(12.5).font(palette.medium))
                    .padding([6, 12])
                    .style(move |_, status| palette.outlined(status))
                    .on_press(Message::PickFolder),
                button(text("Reset").size(12.5).font(palette.medium))
                    .padding([6, 12])
                    .style(move |_, status| palette.outlined(status))
                    .on_press_maybe(self.folder.is_some().then_some(Message::FolderReset)),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(8);

        let mut inputs = vec![SYSTEM_INPUT.to_string()];
        inputs.extend(self.input_names.iter().cloned());
        let current_input = self.input_name.clone().unwrap_or_else(|| SYSTEM_INPUT.to_string());
        let recording = column![
            text("Recording input").size(13).font(palette.medium),
            text("The device armed tracks record from.").size(12).color(palette.text_dim),
            theme::picker(palette, inputs, Some(current_input), Message::InputChosen).width(Length::Fill),
            text("MIDI keyboards").size(13).font(palette.medium),
            text(self.keyboards_found()).size(12).color(palette.text_dim),
            self.midi_picker(),
            text("Hear yourself").size(13).font(palette.medium),
            text("Armed tracks play what the input hears, through their Rec plugins. Use headphones, or speakers will howl.").size(12).color(palette.text_dim),
            theme::picker(palette, HEARINGS, Some(self.hear_input), Message::HearingChosen).width(Length::Fill),
            text("Count in").size(13).font(palette.medium),
            text("Bars of clicks before recording starts, when Loupe is stopped. The take begins where the playhead was.").size(12).color(palette.text_dim),
            theme::picker(palette, COUNT_INS, Some(CountIn(self.count_in_bars)), Message::CountInChosen).width(160),
            text("Pre-roll").size(13).font(palette.medium),
            text("With Punch on, how many bars play before the marked part, so you can catch the beat.").size(12).color(palette.text_dim),
            theme::picker(palette, COUNT_INS, Some(CountIn(self.preroll_bars)), Message::PrerollChosen).width(160),
            text("Recording offset").size(13).font(palette.medium),
            text("Loupe already allows for the delay your audio driver reports. If takes still land early or late against the beat, move them here: a positive number moves every new take later.").size(12).color(palette.text_dim),
            theme::picker(palette, record_offsets(), Some(RecordOffset(self.record_offset_ms)), Message::RecordOffsetChosen).width(160),
        ]
        .spacing(8);

        let current = self.settings_tab;
        let tabs = row(SettingsTab::ALL.map(|tab| {
            button(text(tab.label()).size(13).font(palette.medium))
                .padding([6, 12])
                .style(move |_, status| palette.toggled(tab == current, status))
                .on_press(Message::SettingsTab(tab))
                .into()
        }))
        .spacing(4);
        let page = match current {
            SettingsTab::Display => column![self.theme_picker(), rule(palette), scale, rule(palette), follow, rule(palette), self.meter_settings_section()].spacing(16),
            SettingsTab::File => column![folder, rule(palette), self.autosave_settings()].spacing(16),
            SettingsTab::Recording => recording,
            SettingsTab::Audio => column![self.audio_settings()],
            SettingsTab::Privacy => column![self.privacy_settings(), rule(palette), self.update_settings()].spacing(16),
        };
        let scrolling = iced::widget::scrollable(container(page).padding(iced::Padding::ZERO.right(6))).height(SETTINGS_PAGE_HEIGHT);
        let body = column![tabs, rule(palette), scrolling].spacing(14);
        self.window("Settings".to_string(), body.into(), 560.0)
    }

    pub(crate) fn went_wrong(&self) -> Option<&String> {
        self.problem.as_ref().or(self.startup_problem.as_ref()).or(self.theme_problem.as_ref())
    }

    fn status(&self) -> Option<Element<'_, Message>> {
        let palette = self.palette;
        let line: Element<'_, Message> = if self.exporting {
            Space::new(0, 0).into()
        } else if let Some(notice) = &self.notice {
            text(notice.as_str()).size(12).color(palette.text).into()
        } else if let (Some(words), None) = (self.hint, &self.reading) {
            text(words).size(12).color(palette.text_dim).into()
        } else if let (versions::UpdateState::Found(update), false) = (&self.update_state, self.update_dismissed) {
            row![
                text(format!("Loupe {} is available.", update.version)).size(12).color(palette.text),
                button(text("Update").size(12).font(palette.medium)).padding([3, 12]).style(move |_, status| palette.solid(status)).on_press(Message::InstallUpdate),
                button(text("What's new").size(12)).padding([3, 10]).style(move |_, status| palette.ghost(status)).on_press(Message::OpenVersions),
                button(text("Later").size(12)).padding([3, 10]).style(move |_, status| palette.ghost(status)).on_press(Message::UpdateLater),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
        } else if self.loading > 0 {
            let what = if self.loading == 1 { "1 file".into() } else { format!("{} files", self.loading) };
            text(format!("Loading {what}…")).size(12).color(palette.text_dim).into()
        } else if let Some(reading) = &self.reading {
            text(reading.as_str()).size(12).font(palette.mono).color(palette.text).into()
        } else {
            text(self.hint.unwrap_or_default()).size(12).color(palette.text_dim).into()
        };
        let usage = text(self.resources.summary()).size(12).font(palette.mono).color(palette.text_dim);
        let line = row![container(line).width(Length::Fill).clip(true), usage].spacing(16).align_y(Alignment::Center);
        Some(
            container(line)
                .padding([0, 16])
                .width(Length::Fill)
                .height(STATUS_HEIGHT)
                .align_y(Alignment::Center)
                .style(move |_| palette.bar())
                .into(),
        )
    }
}

fn shortcut_while_typing(key: keyboard::Key, modifiers: keyboard::Modifiers) -> Option<Message> {
    match &key {
        keyboard::Key::Character(_) if !modifiers.command() => None,
        _ => shortcut(key, modifiers),
    }
}

fn shortcut(key: keyboard::Key, modifiers: keyboard::Modifiers) -> Option<Message> {
    use keyboard::key::Named;
    match key {
        keyboard::Key::Named(Named::Space) if modifiers.command() => Some(Message::Pause),
        keyboard::Key::Named(Named::Space) => Some(Message::TogglePlay),
        keyboard::Key::Named(Named::Home) => Some(Message::ToStart),
        keyboard::Key::Named(Named::Escape) => Some(Message::CloseOverlay),
        keyboard::Key::Named(Named::F6) => Some(Message::ToggleMixer),
        keyboard::Key::Named(Named::Delete | Named::Backspace) => Some(Message::Delete),
        keyboard::Key::Character(c) => {
            match (c.to_lowercase().as_str(), modifiers.command(), modifiers.shift()) {
                ("s", false, _) => Some(Message::Split),
                ("r", _, _) => Some(Message::ToggleRecord),
                ("p", false, _) => Some(Message::SetTool(Tool::Pencil)),
                ("c", false, _) => Some(Message::SetTool(Tool::Razor)),
                ("t", false, _) => Some(Message::SetTool(Tool::Mute)),
                ("d", false, _) => Some(Message::SetTool(Tool::Delete)),
                ("k", false, _) => Some(Message::SetTool(Tool::Comp)),
                ("m", true, _) => Some(Message::ToggleMetronome),
                ("b", true, _) => Some(Message::BypassAllFx),
                ("t", true, _) => Some(Message::ToggleTypingKeys),
                ("q", true, _) => Some(Message::RollAction(piano_roll::RollAction::Quantize)),
                ("c", true, _) => Some(Message::CopyClips),
                ("x", true, _) => Some(Message::CutClips),
                ("v", true, _) => Some(Message::PasteClips),
                ("d", true, _) => Some(Message::DuplicateClips),
                ("s", true, false) => Some(Message::Save),
                ("s", true, true) => Some(Message::SaveAs),
                ("o", true, _) => Some(Message::OpenProject),
                ("w", true, _) => Some(Message::GoHome),
                ("g", true, _) => Some(Message::Join),
                ("a", true, _) => Some(Message::SelectAll),
                ("e", true, _) => Some(Message::OpenExport),
                ("z", true, false) => Some(Message::Undo),
                ("z", true, true) | ("y", true, _) => Some(Message::Redo),
                ("i", true, _) => Some(Message::Import),
                _ if modifiers.command() || modifiers.alt() => Some(Message::ScriptKey(c.to_lowercase(), modifiers)),
                _ => None,
            }
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountIn(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordOffset(i32);

fn record_offsets() -> Vec<RecordOffset> {
    (-settings::MOST_RECORD_OFFSET_MS..=settings::MOST_RECORD_OFFSET_MS).map(RecordOffset).collect()
}

impl std::fmt::Display for RecordOffset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            0 => write!(f, "None"),
            ms => write!(f, "{ms:+} ms"),
        }
    }
}

const HEARINGS: [settings::Hearing; 3] = [settings::Hearing::Never, settings::Hearing::WhileArmed, settings::Hearing::WhileRecording];

const COUNT_INS: [CountIn; 4] = [CountIn(settings::COUNT_IN_BARS[0]), CountIn(settings::COUNT_IN_BARS[1]), CountIn(settings::COUNT_IN_BARS[2]), CountIn(settings::COUNT_IN_BARS[3])];

impl std::fmt::Display for CountIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            0 => write!(f, "Off"),
            1 => write!(f, "1 bar"),
            bars => write!(f, "{bars} bars"),
        }
    }
}

fn format_scale(scale: f64) -> String {
    let text = format!("{scale:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

struct Unfocus;

impl Operation for Unfocus {
    fn container(
        &mut self,
        _id: Option<&Id>,
        _bounds: iced::Rectangle,
        operate_on_children: &mut dyn FnMut(&mut dyn Operation<()>),
    ) {
        operate_on_children(self);
    }

    fn focusable(&mut self, state: &mut dyn Focusable, _id: Option<&Id>) {
        state.unfocus();
    }
}

fn unfocus() -> Task<Message> {
    iced_runtime::task::widget(Unfocus).discard()
}

pub(crate) fn format_bpm(bpm: f64) -> String {
    let text = format!("{bpm:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn icon(name: &str, size: f32) -> iced::widget::Text<'static> {
    text(icons::glyph(name).to_string())
        .font(icons::font(name))
        .shaping(text::Shaping::Advanced)
        .size(size)
}

fn icon_button(palette: Palette, name: &str, on_press: Option<Message>) -> Element<'static, Message> {
    button(container(icon(name, 15.0)).center(30))
        .padding(0)
        .style(move |_, status| palette.ghost(status))
        .on_press_maybe(on_press)
        .into()
}

fn upright_rule(palette: Palette) -> Element<'static, Message> {
    container(Space::new(1, Length::Fill)).style(move |_| palette.rule()).into()
}

fn rule(palette: Palette) -> Element<'static, Message> {
    container(Space::new(Length::Fill, 1)).style(move |_| palette.rule()).into()
}

fn hint_for(item: BarItem) -> Option<&'static str> {
    Some(match item {
        BarItem::ToStart => "Jump back to the start of the song",
        BarItem::Play => "Play or pause the song. Space does the same.",
        BarItem::Record => return None,
        BarItem::AllFx => "Take every plugin out of circuit, to hear the song dry without losing a thing. Ctrl+B does the same.",
        BarItem::Position => "Where the playhead is, as bar and beat",
        BarItem::Clock => "Where the playhead is, as minutes and seconds",
        BarItem::Tempo => "The tempo of the song in beats per minute",
        BarItem::Master => "The level everything leaves Loupe at. Right click to automate it.",
        BarItem::History => "Undo and redo your last edits",
        BarItem::Mixer => "Show or hide the mixer",
        BarItem::Settings => "Settings: themes, folders, recording, audio and privacy",
        BarItem::Import => "Bring audio files into the song",
        BarItem::Gap | BarItem::Space | BarItem::End => return None,
    })
}

fn transpose_key(key: keyboard::Key, modifiers: keyboard::Modifiers) -> Option<Message> {
    let steps = match key {
        keyboard::Key::Named(keyboard::key::Named::ArrowUp) => 1,
        keyboard::Key::Named(keyboard::key::Named::ArrowDown) => -1,
        _ => return None,
    };
    Some(Message::RollAction(piano_roll::RollAction::Transpose(steps * if modifiers.shift() { 12 } else { 1 })))
}

fn milliseconds_of(frames: loupe_engine::Frames, rate: u32) -> f64 {
    frames as f64 * 1000.0 / rate.max(1) as f64
}

fn hinted<'a>(piece: impl Into<Element<'a, Message>>, words: &'static str) -> Element<'a, Message> {
    iced::widget::mouse_area(piece.into()).on_enter(Message::Hint(Some(words))).on_exit(Message::Hint(None)).into()
}

impl App {
    fn open_master_window(&mut self, slot: usize) {
        if self.plugins_are_off() {
            self.problem = Some(safe_mode::PLUGINS_OFF_PROBLEM.into());
            return;
        }
        let Some(fx) = self.project.master_fx.get(slot).cloned() else {
            return;
        };

        if loupe_plugins::rack::is_built_in(&fx.path) {
            let values: Vec<f32> = fx.state.chunks_exact(4).map(|four| f32::from_le_bytes([four[0], four[1], four[2], four[3]])).collect();
            let peek = self.peek_at(racks::Spot::Master(slot));
            let rate = self.engine.rate() as f32;
            let bpm = self.project.bpm as f32;

            if let Some(window) = stockwin::Window::open(stockwin::Spot::Master, slot, fx.index, &fx.name, &values, peek, rate, bpm) {
                self.stocks_waiting.push(window);
            }

            return;
        }

        if self.show_on_the_audio_thread(Touched::Master(slot), None) {
            return;
        }

        if let Some(mut racks) = self.take_or_make_racks() {
            racks.follow(&self.project);

            if let Err(why) = racks.show_master(slot) {
                self.problem = Some(why);
            }
            self.plugins_opening = racks.still_opening();
            self.racks.keep(racks);
            self.hand_racks_over();
        } else {
            self.problem = Some("Loupe could not reach its plugins just now. Try again.".into());
        }
    }

    fn open_monitor_window(&mut self, slot: usize) {
        if self.plugins_are_off() {
            self.problem = Some(safe_mode::PLUGINS_OFF_PROBLEM.into());
            return;
        }
        let Some(fx) = self.project.monitor_fx.get(slot).cloned() else {
            return;
        };

        if loupe_plugins::rack::is_built_in(&fx.path) {
            let values: Vec<f32> = fx.state.chunks_exact(4).map(|four| f32::from_le_bytes([four[0], four[1], four[2], four[3]])).collect();
            let peek = self.peek_at(racks::Spot::Monitor(slot));
            let rate = self.engine.rate() as f32;
            let bpm = self.project.bpm as f32;

            if let Some(window) = stockwin::Window::open(stockwin::Spot::Monitor, slot, fx.index, &fx.name, &values, peek, rate, bpm) {
                self.stocks_waiting.push(window);
            }

            return;
        }

        if self.show_on_the_audio_thread(Touched::Monitor(slot), None) {
            return;
        }

        if let Some(mut racks) = self.take_or_make_racks() {
            racks.follow(&self.project);

            if let Err(why) = racks.show_monitor(slot) {
                self.problem = Some(why);
            }
            self.plugins_opening = racks.still_opening();
            self.racks.keep(racks);
            self.hand_racks_over();
        } else {
            self.problem = Some("Loupe could not reach its plugins just now. Try again.".into());
        }
    }
}

impl App {
    fn nudge_racks(&mut self) {
        let Some(mut racks) = self.borrow_racks() else { return };
        racks.nudge();
        self.plugins_opening = racks.still_opening();
        self.racks.keep(racks);
        self.hand_racks_over();
        self.read_peeks();
    }

    fn read_peeks(&mut self) {
        self.knob_names.clear();
        self.held_back.clear();
        self.slot_latency.clear();
        let Ok(held) = self.peeks.lock() else { return };

        for (spot, peek) in held.iter() {
            let (owner, slot, on_clip) = match spot {
                racks::Spot::Track(track, slot) => (track.0, *slot, false),
                racks::Spot::Clip(clip, slot) => (clip.0, *slot, true),
                racks::Spot::Master(slot) => (MASTER_OWNER, *slot, false),
                racks::Spot::Monitor(slot) => (MONITOR_OWNER, *slot, false),
            };

            if peek.held_back {
                self.held_back.insert((owner, slot, on_clip));
            }

            if peek.latency > 0 {
                self.slot_latency.insert((owner, slot, on_clip), peek.latency);
            }

            for (knob, name) in peek.knobs.iter().enumerate() {
                self.knob_names.insert((owner, slot, knob, on_clip), name.clone());
            }
        }
    }

    pub(crate) fn held_back_at(&self, spot: stockwin::Spot, slot: usize) -> bool {
        let key = match spot {
            stockwin::Spot::Track(track) => (track.0, slot, false),
            stockwin::Spot::Clip(clip) => (clip.0, slot, true),
            stockwin::Spot::Master => (MASTER_OWNER, slot, false),
            stockwin::Spot::Monitor => (MONITOR_OWNER, slot, false),
        };
        self.held_back.contains(&key)
    }

    pub(crate) fn delay_at(&self, spot: stockwin::Spot, slot: usize) -> Option<String> {
        let key = match spot {
            stockwin::Spot::Track(track) => (track.0, slot, false),
            stockwin::Spot::Clip(clip) => (clip.0, slot, true),
            stockwin::Spot::Master => (MASTER_OWNER, slot, false),
            stockwin::Spot::Monitor => (MONITOR_OWNER, slot, false),
        };
        let frames = *self.slot_latency.get(&key)? as loupe_engine::Frames;
        Some(format!("{:.1} ms", milliseconds_of(frames, self.engine.rate())))
    }

    pub(crate) fn load_held_back_plugin(&mut self, spot: stockwin::Spot, slot: usize) {
        let Some(mut racks) = self.take_or_make_racks() else {
            self.problem = Some("Loupe could not reach its plugins just now. Try again.".into());

            return;
        };
        let asked = match spot {
            stockwin::Spot::Track(track) => racks.load(track, slot),
            stockwin::Spot::Clip(clip) => racks.load_clip(clip, slot),
            stockwin::Spot::Master => racks.load_master(slot),
            stockwin::Spot::Monitor => racks.load_monitor(slot),
        };

        if let Err(why) = asked {
            self.problem = Some(why);
        }
        self.plugins_opening = racks.still_opening();
        self.racks.keep(racks);
        self.hand_racks_over();
        self.read_peeks();
    }
}


#[cfg(test)]
mod bar_tests {
    use super::*;

    #[test]
    fn the_monitoring_lag_is_shown_in_milliseconds_and_only_while_it_costs_something() {
        assert_eq!(format!("{:.1} ms", milliseconds_of(1_024, 48_000)), "21.3 ms");
        assert_eq!(format!("{:.1} ms", milliseconds_of(64, 48_000)), "1.3 ms");
        assert_eq!(milliseconds_of(0, 48_000), 0.0);
        assert!(milliseconds_of(480, 0).is_finite(), "a sample rate of nothing must not divide by zero");
        let app = App::bare();
        assert_eq!(app.monitor_lag(), None, "a lag was shown with nothing armed");
    }
}

#[cfg(test)]
mod overlay_window_tests {
    use super::*;

    fn torn_off() -> (App, window::Id, window::Id) {
        let mut app = App::bare();
        let main = app.main_window;
        let mixer = window::Id::unique();
        app.mixer_open = true;
        app.mixer_wants_alone = true;
        app.mixer_window = Some(mixer);
        app.mixer_size = mixer::MIXER_WINDOW;
        app.focused = mixer;
        (app, main, mixer)
    }

    fn a_track(app: &mut App, name: &str) -> TrackId {
        match app.project.apply(Command::AddTrack { name: name.into() }) {
            Ok(Outcome::Track(track)) => track,
            _ => panic!("the track was not made"),
        }
    }

    fn a_plugin() -> loupe_engine::Fx {
        loupe_engine::Fx {
            path: std::path::PathBuf::from(loupe_plugins::BUILT_IN),
            index: 1,
            name: "Reverb".into(),
            bypassed: false,
            state: Vec::new(),
            record: false,
            mix: 1.0,
        }
    }

    #[test]
    fn everything_opened_from_the_torn_off_mixer_is_drawn_in_the_mixer_window() {
        let (mut app, main, mixer) = torn_off();
        let track = a_track(&mut app, "Drums");
        let opens = [
            Message::OpenPlugins(track),
            Message::OpenMasterPlugins,
            Message::OpenMonitorPlugins,
            Message::OpenRouting(track),
            Message::OpenKnobs(stockwin::Spot::Track(track), 0),
            Message::MixerMenu { at: Point::new(8.0, 8.0) },
            Message::TrackMenu { track, at: Point::new(8.0, 8.0) },
        ];

        for open in opens {
            let named = format!("{open:?}");
            let _ = app.update(open);
            assert_ne!(app.overlay, Overlay::None, "{named} opened nothing");
            assert!(app.overlay_is_in(mixer), "{named} was not drawn in the mixer window");
            assert!(!app.overlay_is_in(main), "{named} was drawn in the main window as well");
            let _ = app.update(Message::CloseOverlay);
        }
    }

    #[test]
    fn a_double_click_on_a_mixer_name_renames_in_the_mixer_window() {
        let (mut app, main, mixer) = torn_off();
        let track = a_track(&mut app, "Drums");
        let _ = app.update(Message::MixerNameClicked(track));
        let _ = app.update(Message::MixerNameClicked(track));
        assert_eq!(app.overlay, Overlay::Rename { track, at: Point::ORIGIN });
        assert!(app.overlay_is_in(mixer), "the rename box was not drawn in the mixer window");
        assert!(!app.overlay_is_in(main), "the rename box was drawn in the main window as well");
        let _ = app.update(Message::EntryTyped("Kit".to_string()));
        let _ = app.update(Message::EntryEntered);
        assert_eq!(app.project.track(track).map(|found| found.name.clone()), Some("Kit".to_string()));
        assert_eq!(app.overlay, Overlay::None);
    }

    #[test]
    fn a_slot_renamed_from_the_mixer_keeps_its_window_and_applies_the_name() {
        let (mut app, main, mixer) = torn_off();
        app.project.apply(Command::AddMasterFx(a_plugin())).expect("the plugin was not added");
        let _ = app.update(Message::StartRenameFx(stockwin::Spot::Master, 0));
        assert_eq!(app.overlay, Overlay::RenameFx(stockwin::Spot::Master, 0));
        assert!(app.overlay_is_in(mixer), "the slot rename was not drawn in the mixer window");
        assert!(!app.overlay_is_in(main), "the slot rename was drawn in the main window as well");
        let _ = app.update(Message::EntryTyped("Hall".to_string()));
        let _ = app.update(Message::EntryEntered);
        assert_eq!(app.project.master_fx.first().map(|fx| fx.name.clone()), Some("Hall".to_string()));
        assert_eq!(app.overlay, Overlay::None);
    }

    #[test]
    fn an_overlay_opened_from_the_main_window_stays_out_of_the_mixer_window() {
        let (mut app, main, mixer) = torn_off();
        let track = a_track(&mut app, "Drums");
        let _ = app.update(Message::WindowFocused(main));
        let _ = app.update(Message::OpenRouting(track));
        assert!(app.overlay_is_in(main), "the routing sheet left the main window");
        assert!(!app.overlay_is_in(mixer), "the routing sheet was drawn in the mixer window as well");
    }

    #[test]
    fn the_pointer_wandering_over_the_mixer_does_not_take_the_overlay_with_it() {
        let (mut app, main, mixer) = torn_off();
        let track = a_track(&mut app, "Drums");
        let _ = app.update(Message::WindowFocused(main));
        let _ = app.update(Message::PointerAt(mixer, Point::new(20.0, 20.0)));
        let _ = app.update(Message::OpenRouting(track));
        assert!(app.overlay_is_in(main), "hovering the mixer moved the sheet out of the main window");
    }

    #[test]
    fn clicking_the_ruler_keeps_the_selection_and_escape_clears_it() {
        let mut app = App::bare();
        let _ = app.update(Message::SetLoop(Some((48_000, 96_000))));
        let _ = app.update(Message::RulerClicked(60_000));
        assert_eq!(app.playhead, 60_000, "the click did not move the cursor");
        assert_eq!(app.loop_range, Some((48_000, 96_000)), "the click cleared the selection");
        let _ = app.update(Message::CloseOverlay);
        assert_eq!(app.loop_range, None, "Escape did not clear the selection");
    }

    #[test]
    fn a_new_selection_puts_the_cursor_at_its_start_unless_playing() {
        let mut app = App::bare();
        let _ = app.update(Message::SetLoop(Some((48_000, 96_000))));
        let _ = app.update(Message::RangeMade);
        assert_eq!(app.playhead, 48_000, "the cursor did not jump to the selection start");
        app.playing = true;
        let _ = app.update(Message::SetLoop(Some((120_000, 200_000))));
        let _ = app.update(Message::RangeMade);
        assert_eq!(app.playhead, 48_000, "selecting while playing moved the cursor");
    }

    #[test]
    fn space_stops_back_where_play_started_and_ctrl_space_pauses_in_place() {
        let mut app = App::bare();
        app.playhead = 10_000;
        let _ = app.update(Message::TogglePlay);
        app.playhead = 50_000;
        let _ = app.update(Message::TogglePlay);
        assert!(!app.playing);
        assert_eq!(app.playhead, 10_000, "Space did not go back to where play started");
        let _ = app.update(Message::Pause);
        app.playhead = 70_000;
        let _ = app.update(Message::Pause);
        assert!(!app.playing);
        assert_eq!(app.playhead, 70_000, "Ctrl+Space did not pause in place");
        assert_eq!(shortcut(keyboard::Key::Named(keyboard::key::Named::Space), keyboard::Modifiers::CTRL).map(|m| matches!(m, Message::Pause)), Some(cfg!(not(target_os = "macos"))));
    }

    #[test]
    fn a_keyboard_shortcut_opens_in_the_window_that_has_the_keys() {
        let (mut app, main, mixer) = torn_off();
        let _ = app.update(Message::OpenSettings);
        assert!(app.overlay_is_in(mixer), "settings did not open in the focused mixer window");
        let _ = app.update(Message::CloseOverlay);
        let _ = app.update(Message::WindowFocused(main));
        let _ = app.update(Message::OpenSettings);
        assert!(app.overlay_is_in(main), "settings did not open in the focused main window");
    }

    #[test]
    fn the_main_window_takes_an_overlay_whose_window_has_gone() {
        let (mut app, main, mixer) = torn_off();
        let track = a_track(&mut app, "Drums");
        let _ = app.update(Message::OpenRouting(track));
        assert!(app.overlay_is_in(mixer));
        app.mixer_window = None;
        let _ = app.update(Message::Tick);
        assert_eq!(app.overlay, Overlay::Routing(track), "the sheet was lost with the window");
        assert!(app.overlay_is_in(main), "the sheet stayed with a window that is gone");
    }

    #[test]
    fn re_docking_the_mixer_brings_its_overlay_back_to_the_song() {
        let (mut app, main, mixer) = torn_off();
        let track = a_track(&mut app, "Drums");
        let _ = app.update(Message::MixerNameClicked(track));
        let _ = app.update(Message::MixerNameClicked(track));
        assert!(app.overlay_is_in(mixer));
        match closing::window_closed(mixer, main, Some(mixer), false) {
            closing::Closing::Redock => app.mixer_window = None,
            other => panic!("closing the mixer window gave {other:?}"),
        }
        let _ = app.update(Message::Tick);
        assert_eq!(app.overlay, Overlay::Rename { track, at: Point::ORIGIN }, "the rename box was lost on re-docking");
        assert!(app.overlay_is_in(main), "the rename box stayed in the window that was re-docked");
        let _ = app.update(Message::EntryTyped("Kit".to_string()));
        let _ = app.update(Message::EntryEntered);
        assert_eq!(app.project.track(track).map(|found| found.name.clone()), Some("Kit".to_string()));
    }

    #[test]
    fn a_menu_goes_away_with_the_window_it_was_opened_in() {
        let (mut app, _, mixer) = torn_off();
        let _ = app.update(Message::MixerMenu { at: Point::new(8.0, 8.0) });
        assert!(app.overlay_is_in(mixer));
        app.mixer_window = None;
        let _ = app.update(Message::Tick);
        assert_eq!(app.overlay, Overlay::None, "a menu was left behind in the main window");
        assert_eq!(app.overlay_since, None);
    }

    #[test]
    fn a_dead_window_never_gets_the_next_overlay() {
        let (mut app, main, _) = torn_off();
        app.mixer_window = None;
        let track = a_track(&mut app, "Drums");
        let _ = app.update(Message::OpenRouting(track));
        assert!(app.overlay_is_in(main), "the sheet opened in a window that is gone");
    }

    #[test]
    fn a_floating_menu_is_placed_against_the_window_holding_it() {
        let (mut app, main, _) = torn_off();
        app.window = Size::new(1280.0, 760.0);
        let _ = app.update(Message::MixerMenu { at: Point::new(8.0, 8.0) });
        assert_eq!(app.room_for_the_overlay(), mixer::MIXER_WINDOW, "the mixer menu was placed against the main window");
        let _ = app.update(Message::CloseOverlay);
        let _ = app.update(Message::WindowFocused(main));
        let _ = app.update(Message::MixerMenu { at: Point::new(8.0, 8.0) });
        assert_eq!(app.room_for_the_overlay(), app.window, "the docked mixer menu was placed against the mixer window");
    }

    #[test]
    fn the_mixer_window_remembers_how_big_it_is() {
        let (mut app, _, mixer) = torn_off();
        let _ = app.update(Message::ResizedTo(mixer, Size::new(700.0, 300.0)));
        assert_eq!(app.mixer_size, Size::new(700.0, 300.0));
        assert_eq!(app.window, Size::new(1280.0, 760.0), "the mixer window resized the main window");
    }
}

#[cfg(test)]
mod automation_undo {
    use super::*;

    #[test]
    fn each_point_edit_is_its_own_undo_step() {
        let mut app = App::bare();
        app.project.apply(Command::AddTrack { name: "Vox".into() }).unwrap();
        let track = app.project.tracks[0].id;
        let target = loupe_engine::Target::TrackGain(track);
        let _ = app.update(Message::AddEnvelope(target));
        let points = |app: &App| app.project.envelope(target).map_or(0, |shape| shape.points.len());
        let start = points(&app);

        for (at, value) in [(48_000, 0.5), (96_000, 0.8), (144_000, 0.3)] {
            let _ = app.update(Message::PutPoint { target, at, value });
            let _ = app.update(Message::DragPoint { target, which: points(&app) - 1, at, value: value + 0.1 });
            let _ = app.update(Message::PointLetGo);
        }
        assert_eq!(points(&app), start + 3);
        let _ = app.update(Message::Undo);
        assert_eq!(points(&app), start + 2, "one undo took back more than the last point");
        let _ = app.update(Message::Undo);
        assert_eq!(points(&app), start + 1);
    }
}

#[cfg(test)]
mod plugin_windows_while_playing {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const A_HEAVY_WINDOW: Duration = Duration::from_millis(150);

    #[derive(Default)]
    struct Seen {
        shown_off_the_audio_thread: AtomicUsize,
        shown_on_time: std::sync::Mutex<Vec<loupe_engine::PluginWindow>>,
        blocks: AtomicUsize,
    }

    struct Watched(Arc<Seen>);

    impl Chains for Watched {
        fn process_with(&mut self, _track: TrackId, _audio: &mut [[f32; 2]], _side: &[[f32; 2]]) {
            self.0.blocks.fetch_add(1, Ordering::Relaxed);
        }

        fn show(&mut self, _track: TrackId, _slot: usize) -> Result<(), String> {
            self.0.shown_off_the_audio_thread.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(A_HEAVY_WINDOW);
            Ok(())
        }

        fn show_on_time(&mut self, window: &loupe_engine::PluginWindow) {
            self.0.shown_on_time.lock().unwrap().push(window.clone());
        }
    }

    fn playing_with_a_hosted_plugin() -> (App, TrackId, Arc<Seen>) {
        let mut app = App::bare();
        let track = match app.project.apply(Command::AddTrack { name: "Vox".into() }) {
            Ok(Outcome::Track(track)) => track,
            _ => panic!("the track was not made"),
        };
        let source = Arc::new(loupe_engine::Source::from_frames("take", vec![[0.5, 0.5]; app.engine.rate() as usize * 10]));
        app.project.apply(Command::AddClip { track, source, start: 0 }).unwrap();
        let fx = loupe_engine::Fx {
            path: std::path::PathBuf::from("Auto-Tune.vst3"),
            index: 0,
            name: "Auto-Tune".into(),
            bypassed: false,
            state: Vec::new(),
            record: false,
            mix: 1.0,
        };
        app.project.apply(Command::AddFx { track, fx }).unwrap();
        app.engine.set_project(&app.project);
        let seen = Arc::new(Seen::default());
        app.engine.use_chains(Box::new(Watched(seen.clone())));
        app.racks.gone_out();
        app.engine.play();
        let began = Instant::now();

        while seen.blocks.load(Ordering::Relaxed) < 3 {
            assert!(began.elapsed() < Duration::from_secs(5), "the song never ran through the plugins");
            std::thread::sleep(Duration::from_millis(5));
        }
        (app, track, seen)
    }

    #[test]
    fn opening_a_plugin_window_while_playing_leaves_the_plugins_on_the_audio_thread() {
        let (mut app, track, seen) = playing_with_a_hosted_plugin();
        let before = seen.blocks.load(Ordering::Relaxed);
        let began = Instant::now();
        app.open_plugin_window(track, 0);
        std::thread::sleep(A_HEAVY_WINDOW.saturating_sub(began.elapsed()));
        let through_the_plugins = seen.blocks.load(Ordering::Relaxed) - before;
        let blocks_due = began.elapsed().as_millis() as usize / 10;
        app.engine.stop();
        assert_eq!(seen.shown_off_the_audio_thread.load(Ordering::Relaxed), 0, "the window was opened by taking every plugin off the audio thread ({through_the_plugins} of about {blocks_due} blocks went through the plugins)");
        assert!(app.racks.is_out(), "the plugins were not handed back to the audio thread");
        assert!(through_the_plugins + 3 >= blocks_due, "only {through_the_plugins} of about {blocks_due} blocks went through the plugins while the window opened");
        let named = loupe_engine::WindowName { track: "Vox".into(), seat: 0, label: app.fx_label(track, 0) };
        assert_eq!(*seen.shown_on_time.lock().unwrap(), vec![loupe_engine::PluginWindow { which: Touched::Track(track, 0), named: Some(named) }], "the audio thread was not asked to open the window");
    }
}
