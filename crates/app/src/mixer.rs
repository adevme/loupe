use iced::widget::scrollable::{Direction, Scrollable, Scrollbar};
use iced::widget::{button, canvas, column, container, mouse_area, row as hrow, stack, text, text_input, vertical_slider, Space};
use iced::{mouse, Alignment, Color, Element, Length};

use loupe_engine::{ClipId, Command, TrackId};

use crate::{upright_rule, App, Message};

pub const MIXER_HEIGHT: f32 = 236.0;
pub const SHORTEST_MIXER: f32 = 150.0;
pub const MIXER_WINDOW: iced::Size = iced::Size::new(1000.0, 360.0);
const SHORTEST_MIXER_WINDOW: f32 = 420.0;
const GRAB_BAR: f32 = 6.0;
const MENU_INSET: f32 = 12.0;
const STRIP_MARGIN: f32 = 24.0;
const STRIP_WIDTH: f32 = 134.0;
const NAME_LENGTH: usize = 11;
const PAN_STEP_PERCENT: f32 = 2.0;
pub const SILENT_DB: f32 = -60.0;
pub const LOUDEST_DB: f32 = 6.0;
pub const LEVEL_ENTRY_ID: &str = "level-entry";
pub const LOUDEST_MASTER_PERCENT: f32 = 125.0;

pub fn percent_text(gain: f32) -> String {
    format!("{:.0}%", gain * 100.0)
}

pub fn percent_from_typed(typed: &str) -> Option<f32> {
    let number = typed.trim().trim_end_matches('%').trim();
    number.parse::<f32>().ok().filter(|percent| percent.is_finite()).map(|percent| percent.clamp(0.0, LOUDEST_MASTER_PERCENT))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Level {
    Track(TrackId),
    Clip(ClipId),
    Master,
}

pub fn db_from_typed(typed: &str) -> Option<f32> {
    let typed = typed.trim().to_lowercase();
    let number = typed.trim_end_matches("db").trim();

    if number == "-inf" {
        return Some(SILENT_DB);
    }
    number.parse::<f32>().ok().filter(|db| db.is_finite())
}

pub fn gain_from_db(db: f32) -> f32 {
    if db <= SILENT_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn db_from_gain(gain: f32) -> f32 {
    if gain <= 0.0 {
        SILENT_DB
    } else {
        (20.0 * gain.log10()).clamp(SILENT_DB, LOUDEST_DB)
    }
}

pub fn level_text(gain: f32) -> String {
    if gain <= 0.0 {
        "-inf".to_string()
    } else {
        format!("{:+.1}", (20.0 * gain.log10()).max(SILENT_DB))
    }
}

pub fn pan_text(pan: f32) -> String {
    let percent = (pan * 100.0).round() as i32;
    match percent {
        0 => "C".to_string(),
        p if p < 0 => format!("L{}", -p),
        p => format!("R{p}"),
    }
}

impl App {
    pub(crate) fn toggle_solo(&mut self, track: TrackId) {
        let Some(was) = self.project.track(track).map(|t| t.solo) else {
            return;
        };
        let adding = self.modifiers.command();
        let others: Vec<TrackId> = match adding {
            true => Vec::new(),
            false => self.project.tracks.iter().filter(|t| t.solo && t.id != track).map(|t| t.id).collect(),
        };
        let solo = !was || (!adding && !others.is_empty());
        self.transact(None, |project| {
            for other in others {
                project.apply(Command::SetTrackSolo { track: other, solo: false })?;
            }
            project.apply(Command::SetTrackSolo { track, solo })
        });
    }

    pub(crate) fn pan_knob(&self, track: TrackId, pan: f32) -> Element<'_, Message> {
        let palette = self.palette;
        hrow![
            mouse_area(canvas(crate::knob::Knob {
                palette: &self.palette,
                value: pan * 100.0,
                lowest: -100.0,
                highest: 100.0,
                resting: 0.0,
                step: PAN_STEP_PERCENT,
                pixels_per_point: self.pixels_per_point,
                centred: true,
                on_turn: Box::new(move |percent| Message::TrackPan(track, percent / 100.0)),
            })
            .width(20)
            .height(20))
            .on_right_press(Message::OpenAutomation(loupe_engine::Target::TrackPan(track)))
            .on_enter(Message::Hint(Some("Track pan. Drag up and down, right click to automate it.")))
            .on_exit(Message::Hint(None)),
            container(text(pan_text(pan)).size(11).font(palette.mono).color(palette.text_dim))
                .center_x(Length::Fill)
                .center_y(21)
                .style(move |_| palette.readout()),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
    }

    pub(crate) fn level_readout(&self, level: Level, gain: f32) -> Element<'_, Message> {
        let palette = self.palette;

        if self.editing_level == Some(level) {
            return text_input("", &self.entry)
                .id(LEVEL_ENTRY_ID)
                .on_input(Message::EntryTyped)
                .on_submit(Message::LevelEntered)
                .font(palette.mono)
                .size(11.5)
                .padding([2, 4])
                .width(52)
                .style(move |_, status| palette.field(status))
                .into();
        }
        let shown = if level == Level::Master { percent_text(gain) } else { level_text(gain) };
        mouse_area(text(shown).size(11.5).font(palette.mono).color(palette.text))
            .on_press(Message::LevelPressed(level))
            .into()
    }

    fn readouts(&self, level: Level, gain: f32, peak: f32) -> Element<'_, Message> {
        let palette = self.palette;
        hrow![
            container(self.level_readout(level, gain)).center_x(Length::Fill).center_y(21).style(move |_| palette.readout()),
            mouse_area(container(peak_text(palette, peak)).center_x(Length::Fill).center_y(21).style(move |_| palette.readout()))
                .on_press(Message::ResetMaxPeak(level))
                .on_enter(Message::Hint(Some("The loudest peak since you last clicked here or pressed play. Click to reset it.")))
                .on_exit(Message::Hint(None)),
        ]
        .spacing(4)
        .into()
    }

    fn master_strip(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let muted = self.project.master_muted;
        let heard = self
            .project
            .envelope(loupe_engine::Target::MasterGain)
            .and_then(|shape| shape.value_at(self.playhead))
            .unwrap_or(self.project.master);
        let percent = heard * 100.0;
        container(
            column![
                container(Space::new(Length::Fill, 3)).style(move |_| container::Style {
                    background: Some(palette.accent.into()),
                    ..Default::default()
                }),
                strip_title(palette, "", "Master".to_string(), None, None),
                self.fx_button(crate::stockwin::Spot::Master),
                self.fx_button(crate::stockwin::Spot::Monitor),
                hrow![
                    mouse_area(
                        vertical_slider(0.0..=LOUDEST_MASTER_PERCENT, percent, Message::MasterPercent)
                            .step(1.0)
                            .default(100.0)
                            .on_release(Message::DragEnd)
                            .width(FADER_W)
                            .height(Length::Fill)
                            .style(move |_, status| palette.slider(status))
                    )
                    .on_scroll(|delta| Message::WheelOverFader(Level::Master, delta)),
                    meter(palette, self.master_meter),
                ]
                .spacing(6)
                .height(Length::Fill)
                .align_y(Alignment::Center),
                self.readouts(Level::Master, heard, self.master_meter.max),
                button(text("M").size(11.5).font(palette.semibold).width(Length::Fill).center())
                    .padding([3, 0])
                    .width(Length::Fill)
                    .style(move |_, status| palette.mute(muted, status))
                    .on_press(Message::ToggleMasterMute),
            ]
            .spacing(7)
            .align_x(Alignment::Center),
        )
        .padding(7)
        .width(STRIP_WIDTH)
        .height(self.strip_tall())
        .style(move |_| palette.channel())
        .into()
    }
    pub(crate) fn mixer_follows_the_song(&mut self) -> iced::Task<Message> {
        if self.mixer_open && self.mixer_wants_alone && self.mixer_window.is_none() && self.screen == crate::Screen::Song {
            return self.mixer_to_its_own_window();
        }
        iced::Task::none()
    }

    pub(crate) fn mixer_to_its_own_window(&mut self) -> iced::Task<Message> {
        if self.mixer_window.is_some() {
            return iced::Task::none();
        }
        let (_, opening) = iced::window::open(iced::window::Settings {
            size: MIXER_WINDOW,
            min_size: Some(iced::Size::new(SHORTEST_MIXER_WINDOW, SHORTEST_MIXER)),
            icon: iced::window::icon::from_file_data(include_bytes!("../assets/icon.png"), None).ok(),
            exit_on_close_request: false,
            ..iced::window::Settings::default()
        });
        opening.map(Message::MixerWindowOpened)
    }

    fn strip_tall(&self) -> Length {
        match self.mixer_window {
            Some(_) => Length::Fill,
            None => Length::Fixed(self.mixer_height - STRIP_MARGIN - GRAB_BAR),
        }
    }

    fn mixer_tall(&self) -> Length {
        match self.mixer_window {
            Some(_) => Length::Fill,
            None => Length::Fixed(self.mixer_height - GRAB_BAR),
        }
    }

    pub(crate) fn mixer(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let grab_bar = mouse_area(container(Space::new(Length::Fill, GRAB_BAR)).style(move |_| palette.bar()))
            .on_press(Message::MixerGrabbed)
            .interaction(mouse::Interaction::ResizingVertically);
        let shadow = container(Space::new(Length::Fill, 10)).style(move |_| palette.shadow_below(0.9));
        column![grab_bar, stack![self.mixer_strips(), shadow]].into()
    }

    pub(crate) fn mixer_alone(&self) -> Element<'_, Message> {
        container(self.mixer_strips()).width(Length::Fill).height(Length::Fill).into()
    }

    fn landing_mark(&self) -> Element<'_, Message> {
        let palette = self.palette;
        container(Space::new(4, Length::Fill))
            .height(self.strip_tall())
            .style(move |_| container::Style {
                background: Some(palette.accent.into()),
                border: iced::Border::default().rounded(2),
                ..Default::default()
            })
            .into()
    }

    fn mixer_strips(&self) -> Element<'_, Message> {
        let palette = self.palette;
        let strips = self.project.tracks.iter().enumerate().map(|(index, track)| {
            let id = track.id;
            let level = self.track_meter(index);
            let shown = self
                .project
                .envelope(loupe_engine::Target::TrackGain(id))
                .and_then(|shape| shape.value_at(self.playhead))
                .unwrap_or(track.gain);
            let lifted = self.mixer_drag == Some(index);
            let db = db_from_gain(shown);
            let colour = match track.colour {
                Some([r, g, b]) => Color::from_rgb8(r, g, b),
                None => palette.track(track.id.0.saturating_sub(1) as usize),
            };
            let name: String = track.name.chars().take(NAME_LENGTH).collect();
            let muted = track.muted;
            let soloed = track.solo;
            let count = track.sends.len();
            let wired = count > 0 || track.parent.is_some();
            let routes = if count > 0 { format!("→{count}") } else { "→".to_string() };
            let small = |words: String| text(words).size(11.5).font(palette.semibold).width(Length::Fill).center();
            let strip = container(
                column![
                    container(Space::new(Length::Fill, 3)).style(move |_| container::Style {
                        background: Some(colour.into()),
                        ..Default::default()
                    }),
                    strip_title(palette, &format!("{:02}", index + 1), name, track.hidden.then_some(id), Some(id)),
                    self.fx_button(crate::stockwin::Spot::Track(id)),
                    self.pan_knob(id, track.pan),
                    hrow![
                        mouse_area(
                            vertical_slider(SILENT_DB..=LOUDEST_DB, db, move |db| Message::TrackGain(id, db))
                                .step(0.1)
                                .default(0.0)
                                .on_release(Message::DragEnd)
                                .width(FADER_W)
                                .height(Length::Fill)
                                .style(move |_, status| palette.slider(status))
                        )
                        .on_scroll(move |delta| Message::WheelOverFader(Level::Track(id), delta))
                        .on_right_press(Message::OpenAutomation(loupe_engine::Target::TrackGain(id)))
                        .on_enter(Message::Hint(Some("Track volume. Scroll to nudge it, right click to automate it.")))
                        .on_exit(Message::Hint(None)),
                        mouse_area(meter(palette, level))
                            .on_right_press(Message::MeterMenu { track: id, at: None })
                            .on_enter(Message::Hint(Some("Track meter. Right click to choose where it reads: pre-FX, post-FX or post-fader.")))
                            .on_exit(Message::Hint(None)),
                    ]
                    .spacing(6)
                    .height(Length::Fill)
                    .align_y(Alignment::Center),
                    self.readouts(Level::Track(id), shown, level.max),
                    hrow![
                        button(small("M".into()))
                            .padding([3, 0])
                            .width(Length::Fill)
                            .style(move |_, status| palette.mute(muted, status))
                            .on_press(Message::ToggleMute(id)),
                        button(small("S".into()))
                            .padding([3, 0])
                            .width(Length::Fill)
                            .style(move |_, status| palette.solo(soloed, status))
                            .on_press(Message::ToggleSolo(id)),
                        button(small(routes))
                            .padding([3, 0])
                            .width(Length::Fill)
                            .style(move |_, status| palette.route(wired, status))
                            .on_press(Message::OpenRouting(id)),
                    ]
                    .spacing(4),
                ]
                .spacing(7)
                .align_x(Alignment::Center),
            )
            .padding(7)
            .width(STRIP_WIDTH)
            .height(self.strip_tall())
            .style(move |_| {
                let mut look = palette.channel();
                let tint = if muted { crate::timeline::MUTED_HEADER_TINT } else { crate::timeline::HEADER_TINT };
                look.background = Some(palette.sheen(crate::theme::mix(palette.panel, colour, tint)));

                if lifted {
                    look.border = look.border.color(palette.accent).width(2.0);
                }
                look
            });
            let wrapped: Element<'_, Message> = mouse_area(strip)
                .on_press(Message::MixerGrabbedStrip(index))
                .on_enter(Message::MixerOverStrip(index))
                .on_release(Message::MixerDroppedStrip)
                .into();
            wrapped
        });
        let row: Element<'_, Message> = {
            let dragging = self.mixer_drag;
            let landing = self.mixer_over;
            let mut laid = iced::widget::row![].spacing(10);

            for (index, strip) in strips.enumerate() {
                if dragging.is_some() && landing == Some(index) {
                    laid = laid.push(self.landing_mark());
                }
                laid = laid.push(strip);
            }

            if dragging.is_some() && landing == Some(self.project.tracks.len()) {
                laid = laid.push(self.landing_mark());
            }
            laid.into()
        };
        let faders: Element<'_, Message> = if self.project.tracks.is_empty() {
            container(text("Each track gets a fader here.").size(12.5).color(palette.text_dim))
                .center_x(Length::Fill)
                .center_y(self.mixer_tall())
                .into()
        } else {
            container(Scrollable::with_direction(row, Direction::Horizontal(Scrollbar::new().width(7).scroller_width(7))))
                .padding([6, 10])
                .width(Length::Fill)
                .height(self.mixer_tall())
                .into()
        };
        let master = container(self.master_strip())
            .padding([6, 10])
            .height(self.mixer_tall());
        let strips = container(iced::widget::row![master, upright_rule(palette), faders].align_y(Alignment::Center))
            .width(Length::Fill)
            .height(self.mixer_tall())
            .style(move |_| palette.floor());
        mouse_area(strips).on_right_press(Message::MixerMenu { at: self.mixer_menu_at() }).into()
    }

    fn mixer_menu_at(&self) -> iced::Point {
        match self.mixer_window {
            Some(_) => iced::Point::new(MENU_INSET, MENU_INSET),
            None => iced::Point::new(MENU_INSET, (self.window.height - self.mixer_height + GRAB_BAR).max(MENU_INSET)),
        }
    }
}

fn strip_title(palette: crate::theme::Palette, number: &str, name: String, hidden: Option<TrackId>, track: Option<TrackId>) -> Element<'static, Message> {
    let mark: Element<'static, Message> = match hidden {
        Some(track) => button(text(crate::icons::glyph("eye-off").to_string()).font(crate::icons::font("eye-off")).size(12).color(palette.text_dim))
            .padding(0)
            .width(HIDDEN_MARK)
            .style(|_, _| button::Style::default())
            .on_press(Message::SetTrackHidden { track, hidden: false })
            .into(),
        None => Space::new(0, 0).into(),
    };
    let label = text(name).size(12).font(palette.semibold).wrapping(iced::widget::text::Wrapping::None).width(Length::Fill);
    let named: Element<'static, Message> = match track {
        Some(id) => mouse_area(label).on_press(Message::MixerNameClicked(id)).interaction(iced::mouse::Interaction::Text).into(),
        None => label.into(),
    };
    let line = hrow![
        text(number.to_string()).size(10).font(palette.mono).color(palette.text_dim),
        named,
        mark,
    ]
    .spacing(5)
    .width(Length::Fill)
    .align_y(Alignment::Center);
    container(line).height(TITLE_LINE).clip(true).align_y(Alignment::Center).into()
}

fn peak_text(palette: crate::theme::Palette, level: f32) -> Element<'static, Message> {
    let db = 20.0 * level.max(1e-6).log10();
    let (words, colour) = match level {
        l if l <= 0.0 => ("-inf".to_string(), palette.text_faint),
        l if l >= 1.0 => (format!("{db:+.1}"), palette.danger),
        _ => (format!("{db:.1}"), palette.text_dim),
    };
    text(words).size(11.5).font(palette.mono).color(colour).into()
}

pub const METER_W: f32 = 32.0;
const HIDDEN_MARK: f32 = 14.0;
const TITLE_LINE: f32 = 18.0;
const FADER_W: f32 = 20.0;
const HOLD_LINE: f32 = 2.0;
const SCALE_W: f32 = 20.0;
const FLOOR_DB: f32 = -60.0;
const MID_DB: f32 = -12.0;
const HIGH_DB: f32 = -6.0;
const SCALE_MARKS: [f32; 8] = [0.0, -12.0, -24.0, -48.0, -6.0, -36.0, -18.0, 6.0];

pub struct Meter {
    level: crate::metering::Meter,
    palette: crate::theme::Palette,
}

impl canvas::Program<Message> for Meter {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let p = self.palette;
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let h = bounds.height;
        let w = bounds.width - SCALE_W;
        let x = SCALE_W;
        let inset = 5.0;
        let travel = (h - inset * 2.0).max(1.0);
        frame.fill_rectangle(iced::Point::new(x, 0.0), iced::Size::new(w, h), crate::theme::mix(p.panel, p.background, 0.6));
        let db = 20.0 * self.level.shown.max(1e-6).log10();
        let up = |db: f32| ((db - FLOOR_DB) / (LOUDEST_DB - FLOOR_DB)).clamp(0.0, 1.0) * travel;
        let filled = up(db);
        let zones = [(FLOOR_DB, p.meter_low), (MID_DB, p.meter_mid), (HIGH_DB, p.meter_high)];

        for (i, (from_db, colour)) in zones.iter().enumerate() {
            let from = up(*from_db);
            let to = zones.get(i + 1).map_or(travel, |(next, _)| up(*next)).min(filled);

            if to > from {
                let colour = if self.level.shown >= 1.0 { p.danger } else { *colour };
                frame.fill_rectangle(iced::Point::new(x, h - inset - to), iced::Size::new(w, to - from), colour);
            }
        }
        let hold_db = 20.0 * self.level.hold.max(1e-6).log10();

        if hold_db > FLOOR_DB {
            let colour = crate::metering::hold_colour(&p, self.level.hold, hold_db, [(FLOOR_DB, p.meter_low), (MID_DB, p.meter_mid), (HIGH_DB, p.meter_high)]);
            frame.fill_rectangle(iced::Point::new(x, (h - inset - up(hold_db) - HOLD_LINE / 2.0).max(0.0)), iced::Size::new(w, HOLD_LINE), colour);
        }
        let mut labelled: Vec<f32> = Vec::new();

        for mark in SCALE_MARKS {
            let y = (h - inset - up(mark)).round();
            let named = labelled.iter().all(|other| (other - y).abs() >= 11.0);
            frame.fill_rectangle(iced::Point::new(x, y), iced::Size::new(w, 1.0), crate::theme::alpha(p.background, 0.7));
            frame.fill_rectangle(iced::Point::new(SCALE_W - 3.0, y), iced::Size::new(3.0, 1.0), p.text_dim);

            if !named {
                continue;
            }
            labelled.push(y);
            frame.fill_text(canvas::Text {
                content: if mark > 0.0 { format!("+{}", mark as i32) } else { format!("{}", mark.abs() as i32) },
                position: iced::Point::new(SCALE_W - 4.0, y),
                color: p.text_dim,
                size: 9.0.into(),
                font: p.mono,
                horizontal_alignment: iced::alignment::Horizontal::Right,
                vertical_alignment: iced::alignment::Vertical::Center,
                ..canvas::Text::default()
            });
        }
        frame.stroke(
            &canvas::Path::rectangle(iced::Point::new(x + 0.5, 0.5), iced::Size::new(w - 1.0, h - 1.0)),
            canvas::Stroke::default().with_color(p.line).with_width(1.0),
        );
        vec![frame.into_geometry()]
    }
}

pub fn meter(palette: crate::theme::Palette, level: crate::metering::Meter) -> Element<'static, Message> {
    canvas(Meter { level, palette }).width(METER_W).height(Length::Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_song_with_tracks(how_many: usize) -> App {
        let mut app = App::bare();

        for which in 0..how_many {
            app.project.apply(Command::AddTrack { name: format!("Track {which}") }).unwrap();
        }
        app
    }

    #[test]
    fn the_mixer_is_laid_out_docked_under_the_song() {
        let app = a_song_with_tracks(6);
        let _ = app.mixer();
    }

    #[test]
    fn the_mixer_is_laid_out_in_a_window_of_its_own() {
        let mut app = a_song_with_tracks(6);
        app.mixer_window = Some(iced::window::Id::unique());
        let _ = app.mixer_alone();
    }

    #[test]
    fn the_mixer_is_laid_out_while_a_strip_is_being_dragged() {
        let mut app = a_song_with_tracks(6);
        app.mixer_window = Some(iced::window::Id::unique());
        app.mixer_drag = Some(1);
        app.mixer_over = Some(4);
        let _ = app.mixer_alone();
        app.mixer_over = Some(app.project.tracks.len());
        let _ = app.mixer_alone();
    }

    #[test]
    fn the_mixer_is_laid_out_with_no_tracks_at_all() {
        let mut app = a_song_with_tracks(0);
        app.mixer_window = Some(iced::window::Id::unique());
        let _ = app.mixer_alone();
    }
}
