use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::futures::channel::oneshot;
use iced::Task;
use loupe_engine::{Project, SavedProject, Source, TrackId};

use crate::{settings, App, Message, Overlay, Pending, Screen};

pub const EXTENSION: &str = "lp";
const PROJECT_FOLDERS: [&str; 2] = ["Audio", "Exports"];
const NOT_IN_FILE_NAMES: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
const BEING_WRITTEN: &str = ".writing";

fn make_project_folders(project_file: &Path) {
    let Some(folder) = project_file.parent() else {
        return;
    };
    let has_its_own_folder = folder.file_name().is_some_and(|name| Some(name) == project_file.file_stem());

    if has_its_own_folder {
        for name in PROJECT_FOLDERS {
            let _ = std::fs::create_dir_all(folder.join(name));
        }
    }
}

pub(crate) fn write_whole(file: &Path, text: &str) -> std::io::Result<()> {
    let mut unfinished = file.as_os_str().to_owned();
    unfinished.push(BEING_WRITTEN);
    let unfinished = PathBuf::from(unfinished);
    let written = std::fs::File::create(&unfinished)
        .and_then(|mut out| out.write_all(text.as_bytes()).and_then(|()| out.sync_all()))
        .and_then(|()| std::fs::rename(&unfinished, file));

    if written.is_err() {
        let _ = std::fs::remove_file(&unfinished);
    }
    written
}

pub(crate) fn is_a_project(path: &Path) -> bool {
    path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case(EXTENSION))
}

pub(crate) fn file_safe(typed: &str) -> String {
    typed.trim().trim_end_matches('.').chars().filter(|c| !NOT_IN_FILE_NAMES.contains(c)).collect()
}

#[derive(Debug, Clone)]
pub struct Opened {
    saved: SavedProject,
    sources: Vec<Arc<Source>>,
    not_found: Vec<String>,
}

impl Opened {
    pub(crate) fn build(&self, rate: u32) -> (Project, Vec<(TrackId, f32)>) {
        self.saved.build(&self.sources, rate)
    }

    pub(crate) fn missing(&self) -> &[String] {
        &self.not_found
    }
}

impl App {
    pub(crate) fn title(&self) -> String {
        if self.screen == Screen::Home {
            return "Loupe".to_string();
        }
        let unsaved = if self.dirty { " •" } else { "" };
        let name = match self.path.as_deref().and_then(Path::file_stem) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "Untitled".to_string(),
        };
        format!("{name}{unsaved} - Loupe")
    }

    fn dialog_folder(&self) -> PathBuf {
        let beside_the_song = self.path.as_deref().and_then(Path::parent).map(Path::to_path_buf);
        beside_the_song.unwrap_or_else(|| crate::settings::projects_folder(self.folder.as_deref()))
    }

    pub(crate) fn save(&mut self) -> Task<Message> {
        match self.path.clone() {
            Some(path) => {
                self.write_to(path);
                Task::none()
            }
            None => self.save_as(),
        }
    }

    pub(crate) fn take_plugin_window_chords(&mut self) -> Task<Message> {
        let mut doing = Vec::new();
        let asked_to_save = loupe_plugins::sandbox::asked_to_save_the_song();
        let asked_to_undo = loupe_plugins::sandbox::asked_to_undo_an_edit();
        let asked_to_redo = loupe_plugins::sandbox::asked_to_redo_an_edit();

        if asked_to_save && self.overlay != Overlay::SaveName {
            doing.push(self.update(Message::Save));
        }

        if asked_to_undo {
            doing.push(self.update(Message::Undo));
        }

        if asked_to_redo {
            doing.push(self.update(Message::Redo));
        }
        Task::batch(doing)
    }

    pub(crate) fn save_as(&mut self) -> Task<Message> {
        self.entry = self.path.as_deref().map(crate::home::stem).unwrap_or_default();
        self.entry_problem = None;
        self.overlay = Overlay::SaveName;
        Task::batch([
            iced::widget::text_input::focus(crate::menus::ENTRY_ID),
            iced::widget::text_input::select_all(crate::menus::ENTRY_ID),
        ])
    }

    pub(crate) fn save_named(&mut self, typed: &str) {
        let name = file_safe(typed);

        if name.is_empty() {
            return;
        }
        let folder = settings::projects_folder(self.folder.as_deref()).join(&name);
        let file = folder.join(format!("{name}.{EXTENSION}"));

        if file.exists() && self.path.as_deref() != Some(file.as_path()) {
            self.entry_problem = Some(format!("A project called {name} already exists."));
            return;
        }

        if let Err(why) = std::fs::create_dir_all(&folder) {
            self.entry_problem = Some(format!("Could not make {}: {why}", folder.display()));
            return;
        }
        self.overlay = Overlay::None;
        self.write_to(file);
    }

    pub(crate) fn named_project_file(&self) -> Option<PathBuf> {
        let name = file_safe(&self.entry);
        (!name.is_empty()).then(|| {
            settings::projects_folder(self.folder.as_deref()).join(&name).join(format!("{name}.{EXTENSION}"))
        })
    }

    pub(crate) fn save_elsewhere(&mut self) -> Task<Message> {
        self.overlay = Overlay::None;
        let suggested = self
            .path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("Untitled.{EXTENSION}"));
        let start_in = self.dialog_folder();
        Task::perform(
            async move {
                rfd::AsyncFileDialog::new()
                    .add_filter("Loupe project", &[EXTENSION])
                    .set_title("Save project")
                    .set_directory(start_in)
                    .set_file_name(suggested)
                    .save_file()
                    .await
                    .map(|file| file.path().to_path_buf())
            },
            Message::SavePicked,
        )
    }

    pub(crate) fn write_to(&mut self, mut path: PathBuf) {
        if path.extension().is_none() {
            path.set_extension(EXTENSION);
        }
        match self.engine.is_playing() || self.recording.is_some() {
            true => self.gather_fx_state(),
            false => self.gather_fx_state_now(),
        }
        let saved = SavedProject::capture(&self.project, |track| self.heights.get(&track).copied());
        match write_whole(&path, &saved.to_text()) {
            Ok(()) => {
                make_project_folders(&path);
                settings::remember(&path);
                self.happened(crate::scripting::Event::SongSave(path.clone()));
                self.path = Some(path);
                self.dirty = false;
                self.problem = None;
            }
            Err(why) => self.problem = Some(format!("Could not save {}: {why}", path.display())),
        }
    }

    pub(crate) fn ask_to_open(&mut self) -> Task<Message> {
        self.ask_before(Pending::Open)
    }

    pub(crate) fn pick_project(&mut self) -> Task<Message> {
        self.overlay = Overlay::None;
        let start_in = self.dialog_folder();
        Task::perform(
            async move {
                rfd::AsyncFileDialog::new()
                    .add_filter("Loupe project", &[EXTENSION])
                    .set_title("Open project")
                    .set_directory(start_in)
                    .pick_file()
                    .await
                    .map(|file| file.path().to_path_buf())
            },
            Message::ProjectPicked,
        )
    }

    pub(crate) fn read_project(&mut self, path: PathBuf, as_template: bool, safely: bool) -> Task<Message> {
        let rate = self.project.rate;
        self.loading += 1;
        self.problem = None;
        self.opening = Some((crate::home::stem(&path), std::time::Instant::now()));
        let (done, opened) = oneshot::channel();
        let file = path.clone();
        std::thread::spawn(move || {
            let _ = done.send(read_file(&file, rate));
        });
        Task::perform(
            async move { opened.await.unwrap_or_else(|_| Err("opening stopped unexpectedly".into())) },
            move |result| Message::ProjectRead(path.clone(), as_template, safely, result),
        )
    }

    pub(crate) fn refresh_home(&mut self) {
        self.templates = settings::templates(self.folder.as_deref());
        self.recent = settings::recent();
    }

    pub(crate) fn go_home(&mut self) {
        self.set_plugins_off(false);
        self.replace_project(Project::new(self.project.rate), HashMap::new());
        self.overlay = Overlay::None;
        self.screen = Screen::Home;
        self.refresh_home();
    }

    pub(crate) fn save_template(&mut self, typed: &str) {
        let name = file_safe(typed);

        if name.is_empty() {
            return;
        }
        self.overlay = Overlay::None;
        let folder = settings::templates_folder(self.folder.as_deref());
        let file = folder.join(format!("{name}.{EXTENSION}"));
        self.gather_fx_state();
        let saved = SavedProject::capture(&self.project, |track| self.heights.get(&track).copied());
        let written = std::fs::create_dir_all(&folder).and_then(|()| write_whole(&file, &saved.to_text()));
        match written {
            Err(why) => self.problem = Some(format!("Could not save the template {}: {why}", file.display())),
            Ok(()) => {
                self.templates = settings::templates(self.folder.as_deref());
                self.notice = Some(match self.path.is_some() {
                    true => format!("{name} is saved as a template."),
                    false => {
                        self.save_named(typed);
                        match self.path.is_some() {
                            true => format!("{name} is saved as a template, and as a song you can carry on in."),
                            false => format!("{name} is saved as a template. Save the song itself under another name."),
                        }
                    }
                });
            }
        }
    }

    pub(crate) fn replace_project(&mut self, project: Project, heights: HashMap<TrackId, f32>) {
        self.fx_windows_closing.extend(self.fx_windows.drain(..).map(|fx| fx.id));
        self.project = project;
        self.heights = heights;
        self.undo.clear();
        self.redo.clear();
        self.run = None;
        self.choose(None);
        self.armed.clear();
        self.listen_if_armed();
        self.bpm = crate::format_bpm(self.project.bpm);
        self.set_loop(None);

        if self.playing {
            self.engine.stop();
            self.playing = false;
        }
        self.changed();
        self.seek(0);
        self.show_whole_song();
        self.path = None;
        self.dirty = false;
    }

    pub(crate) fn adopt(&mut self, path: PathBuf, opened: Opened, as_template: bool) {
        let (mut project, heights) = opened.saved.build(&opened.sources, self.project.rate);
        let as_saved = project.clone();
        let healed = crate::takes::heal_copied_take_chains(&mut project);
        self.replace_project(project, heights.into_iter().collect());
        let heal_word = crate::takes::word_for_healed(&healed);

        if heal_word.is_some() {
            self.keep_for_undo(as_saved, None);
            self.revision += 1;
        }
        self.screen = Screen::Song;
        let newer = opened.saved.saved_by.as_deref().filter(|by| crate::versions::newer_than_this(by));
        let protect = newer.is_some() || !opened.saved.skipped.is_empty();

        if protect && !as_template {
            self.path = None;
            self.dirty = true;
            let by = newer.map_or("a newer Loupe".to_string(), |by| format!("Loupe {by}"));
            self.notice = Some(format!(
                "This song was saved by {by}, newer than this Loupe ({}). It opened as a copy so your file stays as it was.",
                env!("CARGO_PKG_VERSION")
            ));
        }

        if as_template {
            self.path = None;
            self.dirty = true;
        }

        if !as_template && !protect {
            settings::remember(&path);
            self.happened(crate::scripting::Event::SongOpen(path.clone()));
            self.path = Some(path);
        }

        if let Some(word) = heal_word {
            self.dirty = true;
            self.notice = Some(match self.notice.take() {
                Some(before) => format!("{before} {word}"),
                None => word,
            });
        }
        self.problem = match opened.not_found.as_slice() {
            [] => None,
            [one] => Some(format!("Audio not found: {one}")),
            many => Some(format!("{} audio files not found, first: {}", many.len(), many[0])),
        };
    }
}

fn read_file(path: &Path, rate: u32) -> Result<Opened, String> {
    let text = std::fs::read_to_string(path).map_err(|why| why.to_string())?;
    read_text(&text, rate)
}

pub(crate) fn read_text(text: &str, rate: u32) -> Result<Opened, String> {
    let saved = SavedProject::parse(text)?;
    let mut files: Vec<&PathBuf> = Vec::new();

    for audio in &saved.sources {
        if !files.contains(&audio) {
            files.push(audio);
        }
    }
    let loaded: Vec<Result<Source, String>> = std::thread::scope(|scope| {
        let loading: Vec<_> = files.iter().map(|audio| scope.spawn(move || Source::load(audio, rate))).collect();
        loading
            .into_iter()
            .map(|thread| thread.join().unwrap_or_else(|_| Err("the audio could not be read".into())))
            .collect()
    });
    let mut not_found = Vec::new();
    let read_once: Vec<Arc<Source>> = loaded
        .into_iter()
        .zip(&files)
        .map(|(source, audio)| {
            Arc::new(source.unwrap_or_else(|_| {
                not_found.push(audio.display().to_string());
                Source::missing(audio)
            }))
        })
        .collect();
    let sources = saved
        .sources
        .iter()
        .filter_map(|audio| files.iter().position(|file| *file == audio))
        .map(|index| read_once[index].clone())
        .collect();
    Ok(Opened { saved, sources, not_found })
}

pub fn show_in_folder(file: &Path) -> std::io::Result<()> {
    let mut opener = if cfg!(windows) {
        let mut explorer = std::process::Command::new("explorer");
        explorer.arg(format!("/select,{}", file.display()));
        explorer
    } else {
        let mut opener = std::process::Command::new("xdg-open");
        opener.arg(file.parent().unwrap_or(file));
        opener
    };
    opener.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened_from(project: &Project) -> Opened {
        Opened { saved: SavedProject::capture(project, |_| None), sources: project.sources.clone(), not_found: Vec::new() }
    }

    #[test]
    fn opening_an_old_song_removes_the_copied_take_chains_in_one_undo_step() {
        let (old, _, takes) = crate::takes::tests::an_old_song();
        let plugins = |project: &Project| project.tracks.iter().map(|track| track.fx.len()).sum::<usize>();
        let mut app = App::bare();
        let song = std::env::temp_dir().join(format!("loupe-heal-{}.lp", std::process::id()));
        app.adopt(song, opened_from(&old), true);
        assert_eq!(plugins(&app.project), 2, "the copied chains were loaded");
        assert_eq!(
            app.notice.as_deref(),
            Some("Removed the copied Vox plugins from 3 take tracks; they now play through Vox. Ctrl+Z puts them back.")
        );
        assert!(app.dirty, "the healed song is not marked to be saved");
        let _ = app.update(Message::Undo);
        assert_eq!(plugins(&app.project), 8, "Ctrl+Z did not put the copies back");
        assert_eq!(takes.len(), 3);
        assert!(app.project.tracks.iter().filter(|track| track.name.starts_with("Vox take ")).all(|track| track.fx.len() == 2 && track.sends.len() == 1));
        let _ = app.update(Message::Undo);
        assert_eq!(plugins(&app.project), 8, "opening the song was more than one undo step");
    }

    #[test]
    fn a_song_with_nothing_to_heal_opens_clean_with_no_undo_step() {
        let mut project = Project::new(48_000);
        project.apply(loupe_engine::Command::AddTrack { name: "Vox".into() }).unwrap();
        let mut app = App::bare();
        app.adopt(std::env::temp_dir().join("loupe-clean.lp"), opened_from(&project), true);
        assert!(app.notice.is_none());
        assert!(app.undo.is_empty());
    }

    // Reads a real song, leaves the file alone, and says what the heal would do:
    // LOUPE_HEAL_SONG=/path/to/song.lp cargo test -p loupe what_a_real_song -- --ignored --nocapture
    #[test]
    #[ignore]
    fn what_a_real_song_would_lose() {
        let Some(path) = std::env::var_os("LOUPE_HEAL_SONG") else { return };
        let text = std::fs::read_to_string(&path).unwrap();
        let saved = SavedProject::parse(&text).unwrap();
        let sources: Vec<Arc<Source>> = saved.sources.iter().map(|file| Arc::new(Source::missing(file))).collect();
        let (mut project, _) = saved.build(&sources, saved.rate);
        let before: usize = project.tracks.iter().map(|track| track.fx.len()).sum();
        let as_saved = project.clone();
        let healed = crate::takes::heal_copied_take_chains(&mut project);
        let after: usize = project.tracks.iter().map(|track| track.fx.len()).sum();
        println!("plugins on tracks: {before} -> {after}; {healed:?}");

        for track in &as_saved.tracks {
            let Some(source) = track.name.split(" take ").next().and_then(|name| as_saved.tracks.iter().find(|one| one.name == name)) else { continue };

            if source.id == track.id || !track.name.contains(" take ") {
                continue;
            }
            let differs: Vec<String> = track.fx.iter().zip(&source.fx).enumerate().filter(|(_, (one, other))| one.state != other.state || one.path != other.path || one.index != other.index || one.bypassed != other.bypassed || one.mix != other.mix).map(|(slot, (one, _))| format!("{slot}:{}", one.path.display())).collect();
            let healed_now = project.track(track.id).is_some_and(|now| now.fx.is_empty());
            let sounding = track.clips.iter().filter(|clip| !clip.is_silent()).count();
            println!("{} | clips {} sounding {sounding} | fx {} vs {} | sends same {} | gain {} pan {} | healed {healed_now} | differs {differs:?}", track.name, track.clips.len(), track.fx.len(), source.fx.len(), track.sends == source.sends, track.gain, track.pan);
        }
    }

    #[test]
    fn a_dropped_song_is_told_apart_from_dropped_audio() {
        assert!(is_a_project(Path::new("/songs/Get High/Get High.lp")));
        assert!(is_a_project(Path::new("C:\\Songs\\Trap.LP")));
        assert!(!is_a_project(Path::new("/songs/Get High/Audio/lead.wav")));
        assert!(!is_a_project(Path::new("/songs/lead")));
    }

    #[test]
    fn saving_over_a_song_replaces_it_whole_and_leaves_nothing_half_written() {
        let folder = std::env::temp_dir().join(format!("loupe-save-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let song = folder.join("Song.lp");
        std::fs::write(&song, "the old song, which was longer").unwrap();
        write_whole(&song, "the new song").unwrap();
        assert_eq!(std::fs::read_to_string(&song).unwrap(), "the new song");
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().filter_map(Result::ok).map(|entry| entry.file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("Song.lp")]);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
