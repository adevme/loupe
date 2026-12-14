#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::f32::consts::TAU;
use std::time::Duration;

use iced::widget::{button, column, container, row, text};
use iced::{Element, Length, Subscription, Task, Theme};
use loupe_stock::{KeyListener, Tune, Chorus, Gate, Meter, Multiband, Transient, Compressor, Deesser, Saturation, Delay, Effect, Equalizer, Limiter, Reverb, Rider, Doubler, Denoise};
use loupe_stock_ui::{KeyEditor, KeyMessage, TuneEditor, Change, ChorusEditor, GateEditor, MeterEditor, MultibandEditor, TransientEditor, CompressorEditor, DeesserEditor, SaturationEditor, DelayEditor, EqEditor, EqMessage, LimiterEditor, Look, ReverbEditor, RiderEditor, DoublerEditor, DenoiseEditor};

const RATE: f32 = 48_000.0;
const BPM: f32 = 120.0;
const FRAMES_PER_TICK: usize = 768;
const TABS: [&str; 17] = ["Loupe EQ", "Loupe Compressor", "Loupe Limiter", "Loupe Delay", "Loupe Reverb", "Loupe De-esser", "Loupe Saturation", "Loupe Chorus", "Loupe Transient", "Loupe Gate", "Loupe Meter", "Loupe Multiband", "Loupe Tune", "Loupe Key", "Loupe Rider", "Loupe Doubler", "Loupe De-noise"];

struct Beat {
    clock: u64,
    sung: f32,
    noise: u32,
    hat_last: f32,
}

impl Beat {
    fn voice(&mut self) -> [f32; 2] {
        let t = self.clock as f32 / RATE;
        let notes = [57.0, 60.0, 62.0, 64.0, 62.0, 60.0];
        let offs = [0.3, -0.35, 0.2, -0.25, 0.4, -0.2];
        let which = (t / 1.2) as usize % notes.len();
        let note = notes[which] + offs[which] + 0.2 * (TAU * 5.0 * t).sin();
        let hz = 440.0 * 2f32.powf((note - 69.0) / 12.0);
        self.sung = (self.sung + hz / RATE).fract();
        self.clock += 1;
        let tone = (1..6).map(|n| (TAU * n as f32 * self.sung).sin() / n as f32).sum::<f32>() * 0.25;
        [tone, tone]
    }

    fn next(&mut self) -> [f32; 2] {
        let t = self.clock as f32 / RATE;
        let beat_length = 60.0 / BPM;
        let in_beat = t % beat_length;
        let beat = (t / beat_length) as u64;
        let eighth = t % (beat_length / 2.0);
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        let white = self.noise as f32 / u32::MAX as f32 * 2.0 - 1.0;
        let sweep = 45.0 + 90.0 * (-in_beat * 30.0).exp();
        let kick = 0.9 * (-in_beat * 9.0).exp() * (TAU * sweep * in_beat).sin();
        let snare = if beat % 2 == 1 { (-in_beat * 18.0).exp() * (0.35 * white + 0.2 * (TAU * 185.0 * in_beat).sin()) } else { 0.0 };
        let bright = white - self.hat_last;
        self.hat_last = white;
        let hat = 0.08 * (-eighth * 90.0).exp() * bright;
        let notes = [220.0, 277.18, 329.63, 440.0, 329.63, 277.18];
        let half_bar = beat_length * 2.0;
        let note = notes[((t / half_bar) as usize) % notes.len()];
        let since = t % half_bar;
        let pluck = 0.22 * (-since * 5.0).exp() * ((TAU * note * since).sin() + 0.4 * (TAU * 2.0 * note * since).sin());
        self.clock += 1;
        let middle = kick + snare + pluck;
        [middle + hat, middle - hat * 0.5]
    }
}

struct Preview {
    tab: usize,
    beat: Beat,
    eq: Equalizer,
    compressor: Compressor,
    limiter: Limiter,
    delay: Delay,
    reverb: Reverb,
    deesser: Deesser,
    saturation: Saturation,
    chorus: Chorus,
    transient: Transient,
    gate: Gate,
    meter: Meter,
    multiband: Multiband,
    tune: Tune,
    key: KeyListener,
    eq_editor: EqEditor,
    compressor_editor: CompressorEditor,
    limiter_editor: LimiterEditor,
    delay_editor: DelayEditor,
    reverb_editor: ReverbEditor,
    deesser_editor: DeesserEditor,
    saturation_editor: SaturationEditor,
    chorus_editor: ChorusEditor,
    transient_editor: TransientEditor,
    gate_editor: GateEditor,
    meter_editor: MeterEditor,
    multiband_editor: MultibandEditor,
    tune_editor: TuneEditor,
    key_editor: KeyEditor,
    rider: Rider,
    doubler: Doubler,
    denoise: Denoise,
    rider_editor: RiderEditor,
    doubler_editor: DoublerEditor,
    denoise_editor: DenoiseEditor,
    look: Look,
}

#[derive(Debug, Clone)]
enum Message {
    Tab(usize),
    Eq(EqMessage),
    Knob(Change),
    Key(KeyMessage),
    Tick,
}

impl Preview {
    fn new() -> (Self, Task<Message>) {
        let look = Look::default();
        let mut eq = Equalizer::new();
        let mut compressor = Compressor::new();
        let mut limiter = Limiter::new();
        let mut delay = Delay::new();
        let mut reverb = Reverb::new();
        let mut deesser = Deesser::new();
        let mut saturation = Saturation::new();
        let mut chorus = Chorus::new();
        let mut rider = Rider::new();
        rider.prepare(RATE);
        let mut doubler = Doubler::new();
        doubler.prepare(RATE);
        let mut denoise = Denoise::new();
        denoise.prepare(RATE);
        let mut transient = Transient::new();
        let mut gate = Gate::new();
        let mut meter = Meter::new();
        let mut multiband = Multiband::new();
        let mut tune = Tune::new();
        let mut key = KeyListener::new();

        for effect in [&mut eq as &mut dyn Effect, &mut compressor, &mut limiter, &mut delay, &mut reverb, &mut deesser, &mut saturation, &mut chorus, &mut transient, &mut gate, &mut meter, &mut multiband, &mut tune, &mut key] {
            effect.prepare(RATE);
            effect.set_tempo(BPM);
        }
        let tab = std::env::args().nth(1).and_then(|tab| tab.parse().ok()).unwrap_or(0usize).min(TABS.len() - 1);
        let preview = Self {
            tab,
            beat: Beat { sung: 0.0, clock: 0, noise: 7, hat_last: 0.0 },
            eq_editor: EqEditor::new(RATE, Some(eq.scopes()), look),
            compressor_editor: CompressorEditor::new(Some(compressor.history()), look),
            limiter_editor: LimiterEditor::new(Some(limiter.history()), look),
            delay_editor: DelayEditor::new(BPM, look),
            reverb_editor: ReverbEditor::new(look),
            deesser_editor: DeesserEditor::new(Some(deesser.history()), look),
            saturation_editor: SaturationEditor::new(look),
            chorus_editor: ChorusEditor::new(look),
            transient_editor: TransientEditor::new(Some(transient.history()), look),
            gate_editor: GateEditor::new(Some(gate.history()), look),
            meter_editor: MeterEditor::new(Some(meter.readings()), look),
            multiband_editor: MultibandEditor::new(Some(multiband.history()), look),
            tune_editor: TuneEditor::new(Some(tune.history()), Some(tune.tuning()), look),
            rider_editor: RiderEditor::new(Some(rider.history()), look),
            doubler_editor: DoublerEditor::new(look),
            denoise_editor: DenoiseEditor::new(Some(denoise.spectra()), RATE, look),
            key_editor: KeyEditor::new(Some(key.findings()), look),
            rider,
            doubler,
            denoise,
            eq,
            compressor,
            limiter,
            delay,
            reverb,
            deesser,
            saturation,
            chorus,
            transient,
            gate,
            meter,
            multiband,
            tune,
            key,
            look,
        };
        let mut preview = preview;

        if std::env::var_os("PREVIEW_BANDS").is_some() {
            use loupe_stock::{dynamic_knob, knob, BandShape, Dynamic, Knob};
            let bands = [
                (1usize, BandShape::LowCut, 90.0f32, 0.0f32, 0.71f32, false),
                (2, BandShape::Bell, 380.0, -3.5, 2.0, false),
                (0, BandShape::Bell, 2500.0, 4.0, 1.2, true),
            ];

            for (band, shape, hz, gain, q, dynamic) in bands {
                let changes = vec![(knob(band, Knob::On), 1.0), (knob(band, Knob::Shape), shape.index()), (knob(band, Knob::Freq), hz), (knob(band, Knob::Gain), gain), (knob(band, Knob::Q), q), (dynamic_knob(band, Dynamic::On), if dynamic { 1.0 } else { 0.0 })];

                for (index, value) in preview.eq_editor.update(EqMessage::Add { band, changes }) {
                    preview.eq.set(index, value);
                }
            }
        }
        (preview, Task::none())
    }

    fn effect(&mut self) -> &mut dyn Effect {
        match self.tab {
            0 => &mut self.eq,
            1 => &mut self.compressor,
            2 => &mut self.limiter,
            3 => &mut self.delay,
            4 => &mut self.reverb,
            5 => &mut self.deesser,
            6 => &mut self.saturation,
            7 => &mut self.chorus,
            8 => &mut self.transient,
            9 => &mut self.gate,
            10 => &mut self.meter,
            11 => &mut self.multiband,
            12 => &mut self.tune,
            13 => &mut self.key,
            14 => &mut self.rider,
            15 => &mut self.doubler,
            _ => &mut self.denoise,
        }
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Tab(tab) => self.tab = tab,
            Message::Key(message) => {
                self.key_editor.update(message);
            }
            Message::Eq(message) => {
                for (index, value) in self.eq_editor.update(message) {
                    self.eq.set(index, value);
                }
            }
            Message::Knob(change) => {
                let changes = match self.tab {
                    1 => self.compressor_editor.update(change),
                    2 => self.limiter_editor.update(change),
                    3 => self.delay_editor.update(change),
                    4 => self.reverb_editor.update(change),
                    5 => self.deesser_editor.update(change),
                    6 => self.saturation_editor.update(change),
                    7 => self.chorus_editor.update(change),
                    8 => self.transient_editor.update(change),
                    9 => self.gate_editor.update(change),
                    10 => self.meter_editor.update(change),
                    11 => self.multiband_editor.update(change),
                    12 => self.tune_editor.update(change),
                    14 => self.rider_editor.update(change),
                    15 => self.doubler_editor.update(change),
                    _ => self.denoise_editor.update(change),
                };

                for (index, value) in changes {
                    self.effect().set(index, value);
                }
            }
            Message::Tick => {
                let singing = self.tab == 12;
                let mut block: Vec<[f32; 2]> = (0..FRAMES_PER_TICK).map(|_| if singing { self.beat.voice() } else { self.beat.next() }).collect();
                self.effect().process(&mut block);
                match self.tab {
                    0 => self.eq_editor.tick(),
                    1 => self.compressor_editor.tick(),
                    2 => self.limiter_editor.tick(),
                    5 => self.deesser_editor.tick(),
                    8 => self.transient_editor.tick(),
                    9 => self.gate_editor.tick(),
                    10 => self.meter_editor.tick(),
                    11 => self.multiband_editor.tick(),
                    12 => self.tune_editor.tick(),
                    13 => self.key_editor.tick(),
                    14 => self.rider_editor.tick(),
                    16 => self.denoise_editor.tick(),
                    _ => {}
                }
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let look = self.look;
        let tabs = row(TABS.iter().enumerate().map(|(index, name)| {
            let chosen = index == self.tab;
            button(text(name.trim_start_matches("Loupe ")).size(11.5).wrapping(iced::widget::text::Wrapping::None))
                .padding([5, 7])
                .style(move |_, status| {
                    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                    button::Style {
                        background: Some(if chosen { look.raised } else if hovered { look.panel } else { look.background }.into()),
                        text_color: if chosen { look.text } else { look.text_dim },
                        border: iced::Border::default().rounded(6),
                        ..Default::default()
                    }
                })
                .on_press(Message::Tab(index))
                .into()
        }))
        .spacing(4);
        let bar = container(iced::widget::scrollable(tabs).direction(iced::widget::scrollable::Direction::Horizontal(iced::widget::scrollable::Scrollbar::new().width(0).scroller_width(0))))
            .padding([5, 8])
            .width(Length::Fill)
            .style(move |_| container::Style { background: Some(look.background.into()), ..Default::default() });
        let body = match self.tab {
            0 => self.eq_editor.view().map(Message::Eq),
            1 => self.compressor_editor.view().map(Message::Knob),
            2 => self.limiter_editor.view().map(Message::Knob),
            3 => self.delay_editor.view().map(Message::Knob),
            4 => self.reverb_editor.view().map(Message::Knob),
            5 => self.deesser_editor.view().map(Message::Knob),
            6 => self.saturation_editor.view().map(Message::Knob),
            7 => self.chorus_editor.view().map(Message::Knob),
            8 => self.transient_editor.view().map(Message::Knob),
            9 => self.gate_editor.view().map(Message::Knob),
            10 => self.meter_editor.view().map(Message::Knob),
            11 => self.multiband_editor.view().map(Message::Knob),
            12 => self.tune_editor.view().map(Message::Knob),
            13 => self.key_editor.view().map(Message::Key),
            14 => self.rider_editor.view().map(Message::Knob),
            15 => self.doubler_editor.view().map(Message::Knob),
            _ => self.denoise_editor.view().map(Message::Knob),
        };
        column![bar, body].into()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_millis(16)).map(|_| Message::Tick)
    }
}

fn main() -> iced::Result {
    iced::application("Loupe plugins", Preview::update, Preview::view)
        .subscription(Preview::subscription)
        .theme(|_| Theme::Dark)
        .font(include_bytes!("../../app/assets/Inter-Regular.ttf").as_slice())
        .font(include_bytes!("../../app/assets/Inter-Medium.ttf").as_slice())
        .font(include_bytes!("../../app/assets/Inter-SemiBold.ttf").as_slice())
        .font(include_bytes!("../../app/assets/JetBrainsMono-Regular.ttf").as_slice())
        .font(include_bytes!("../../app/assets/JetBrainsMono-Medium.ttf").as_slice())
        .default_font(iced::Font::with_name("Inter"))
        .antialiasing(true)
        .window_size((1060.0, 600.0))
        .run_with(Preview::new)
}
