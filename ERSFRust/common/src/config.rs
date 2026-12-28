//! A mod's settings: declared once, as statics, and everything else follows from that. The file next to the DLL with
//! its comments, the page in ERPF, reading them (one atomic load) and taking over changes while the game runs.
use std::{
    fmt::Write as _,
    fs,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, SystemTime},
};

use toml::{Table, Value};

#[derive(Clone, Copy)]
pub enum Kind {
    Switch,
    Range { min: f64, max: f64, step: f64 },
    Whole { min: i64, max: i64, step: i64 },
    /// What stands in the file, and what the options page shows for it.
    Choice(&'static [(&'static str, &'static str)]),
}

pub struct Setting {
    pub section: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    /// Only takes effect when the game starts.
    pub restart: bool,
    /// For a choice its position in the list.
    default: f64,
    value: AtomicU64,
}

impl Setting {
    const fn new(section: &'static str, key: &'static str, kind: Kind, default: f64) -> Self {
        Self { section, key, label: "", help: "", kind, restart: false, default, value: AtomicU64::new(default.to_bits()) }
    }

    pub const fn switch(section: &'static str, key: &'static str, default: bool) -> Self {
        Self::new(section, key, Kind::Switch, if default { 1.0 } else { 0.0 })
    }

    pub const fn range(section: &'static str, key: &'static str, default: f64, min: f64, max: f64, step: f64) -> Self {
        Self::new(section, key, Kind::Range { min, max, step }, default)
    }

    pub const fn whole(section: &'static str, key: &'static str, default: i64, min: i64, max: i64, step: i64) -> Self {
        Self::new(section, key, Kind::Whole { min, max, step }, default as f64)
    }

    pub const fn choice(
        section: &'static str,
        key: &'static str,
        default: usize,
        choices: &'static [(&'static str, &'static str)],
    ) -> Self {
        Self::new(section, key, Kind::Choice(choices), default as f64)
    }

    pub const fn text(mut self, label: &'static str, help: &'static str) -> Self {
        self.label = label;
        self.help = help;
        self
    }

    pub const fn after_restart(mut self) -> Self {
        self.restart = true;
        self
    }

    pub fn number(&self) -> f64 {
        f64::from_bits(self.value.load(Relaxed))
    }

    pub fn on(&self) -> bool {
        self.number() != 0.0
    }

    pub fn get(&self) -> f32 {
        self.number() as f32
    }

    pub fn index(&self) -> usize {
        self.number() as usize
    }

    /// Changes the value for this session only.
    pub fn set(&self, value: f64) {
        self.value.store(self.fit(value).to_bits(), Relaxed);
        GENERATION.fetch_add(1, Relaxed);
    }

    fn fit(&self, value: f64) -> f64 {
        if !value.is_finite() {
            return self.default;
        }
        match self.kind {
            Kind::Switch => f64::from(value != 0.0),
            Kind::Range { min, max, .. } => value.clamp(min, max),
            Kind::Whole { min, max, .. } => value.round().clamp(min as f64, max as f64),
            Kind::Choice(list) => value.round().clamp(0.0, list.len() as f64 - 1.0),
        }
    }

    fn from_toml(&self, value: &Value) -> Option<f64> {
        let number = match (self.kind, value) {
            (Kind::Switch, Value::Boolean(b)) => f64::from(*b),
            (Kind::Choice(list), Value::String(s)) => list.iter().position(|(v, _)| v.eq_ignore_ascii_case(s))? as f64,
            // Someone may leave out the quotes of a choice like "8192".
            (Kind::Choice(list), Value::Integer(i)) => list.iter().position(|(v, _)| *v == i.to_string())? as f64,
            (Kind::Range { .. } | Kind::Whole { .. }, Value::Integer(i)) => *i as f64,
            (Kind::Range { .. } | Kind::Whole { .. }, Value::Float(f)) => *f,
            _ => return None,
        };
        Some(self.fit(number))
    }

    /// The value as it stands in the file.
    fn written(&self, value: f64) -> String {
        match self.kind {
            Kind::Switch => (value != 0.0).to_string(),
            Kind::Range { .. } => format!("{value:?}"),
            Kind::Whole { .. } => format!("{}", value as i64),
            Kind::Choice(list) => format!("\"{}\"", list[value as usize].0),
        }
    }

    /// The lines of the file for this setting.
    fn entry(&self) -> String {
        let mut out = String::new();
        for line in wrap(self.help, 108) {
            let _ = writeln!(out, "# {line}");
        }
        let _ = match self.kind {
            Kind::Switch => Ok(()),
            Kind::Range { min, max, .. } => writeln!(out, "# {min} to {max}, default {}", self.default),
            Kind::Whole { min, max, .. } => writeln!(out, "# {min} to {max}, default {}", self.default),
            Kind::Choice(list) => {
                let names: Vec<_> = list.iter().map(|(v, _)| format!("\"{v}\"")).collect();
                writeln!(out, "# {}", names.join(", "))
            }
        };
        if self.restart {
            out.push_str("# Takes effect after a restart.\n");
        }
        let _ = writeln!(out, "{} = {}", self.key, self.written(self.default));
        out
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().expect("never empty");
        if !line.is_empty() && line.len() + word.len() >= width {
            lines.push(word.to_owned());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines.retain(|l| !l.is_empty());
    lines
}

static GENERATION: AtomicU32 = AtomicU32::new(1);

/// Goes up with every change of any setting: whoever derives something from the settings looks whether it moved.
pub fn generation() -> u32 {
    GENERATION.load(Relaxed)
}

pub struct Config {
    pub name: &'static str,
    /// The first line of the file, and the text on the options page.
    pub about: &'static str,
    pub settings: &'static [&'static Setting],
    /// Titles and texts of sections: name, title, text.
    pub sections: &'static [(&'static str, &'static str, &'static str)],
    pub presets: &'static [Preset],
}

/// Sets everything at once.
pub struct Preset {
    pub name: &'static str,
    pub help: &'static str,
    /// Everything that isn't here gets its default.
    pub values: &'static [(&'static Setting, f64)],
}

static PATH: OnceLock<PathBuf> = OnceLock::new();
static MODIFIED: Mutex<Option<SystemTime>> = Mutex::new(None);

impl Config {
    /// Reads the file, or writes it if there is none, and watches it for changes from then on.
    pub fn start(&'static self, path: PathBuf) {
        if let Ok(text) = fs::read_to_string(&path) {
            if let Some(more) = self.with_missing(&text) {
                let _ = fs::write(&path, more);
            }
        } else if let Err(e) = fs::write(&path, self.default_file()) {
            crate::log!("{} can't be written: {e}", path.display());
        }
        let _ = PATH.set(path);
        self.reload();
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = PATH.get().and_then(|p| fs::metadata(p).ok()?.modified().ok());
                if now.is_some() && now != *MODIFIED.lock().unwrap_or_else(|e| e.into_inner()) {
                    self.reload();
                }
            }
        });
    }

    pub fn reload(&self) {
        let Some(path) = PATH.get() else { return };
        *MODIFIED.lock().unwrap_or_else(|e| e.into_inner()) = fs::metadata(path).and_then(|m| m.modified()).ok();
        let Ok(text) = fs::read_to_string(path) else { return };
        match text.parse::<Table>() {
            Ok(table) => self.take(&table),
            Err(e) => crate::log!("{} has an error, the settings stay as they are: {}", path.display(), e.message()),
        }
    }

    fn take(&self, table: &Table) {
        for s in self.settings {
            let Some(value) = table.get(s.section).and_then(|t| t.get(s.key)) else { continue };
            match s.from_toml(value) {
                Some(new) if new != s.number() => {
                    crate::log!("[{}] {} = {}", s.section, s.key, s.written(new));
                    s.set(new);
                }
                Some(_) => {}
                None => crate::log!("[{}] {} = {value} is not possible, it stays {}", s.section, s.key, s.written(s.number())),
            }
        }
    }

    /// Changes a setting for this session: "Section.Key" and the value as in the file.
    pub fn set(&self, name: &str, value: &str) -> bool {
        let Some(s) = self.settings.iter().find(|s| name.eq_ignore_ascii_case(&format!("{}.{}", s.section, s.key))) else {
            return false;
        };
        let parsed = format!("v = {value}").parse::<Table>().or_else(|_| format!("v = \"{value}\"").parse::<Table>());
        let Some(new) = parsed.ok().and_then(|t| s.from_toml(t.get("v")?)) else { return false };
        s.set(new);
        true
    }

    pub fn default_file(&self) -> String {
        let mut out = String::new();
        for line in wrap(self.about, 108) {
            let _ = writeln!(out, "# {line}");
        }
        for section in self.section_names() {
            let _ = writeln!(out, "\n[{section}]");
            for s in self.settings.iter().filter(|s| s.section == section) {
                out.push_str(&s.entry());
            }
        }
        out
    }

    fn section_names(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        for s in self.settings {
            if !names.contains(&s.section) {
                names.push(s.section);
            }
        }
        names
    }

    /// The file with the settings added that a newer version brought. None if it has them all or can't be read.
    fn with_missing(&self, text: &str) -> Option<String> {
        let table = text.parse::<Table>().ok()?;
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let mut added = false;
        for s in self.settings {
            if table.get(s.section).and_then(|t| t.get(s.key)).is_some() {
                continue;
            }
            added = true;
            let header = format!("[{}]", s.section);
            let at = match lines.iter().position(|l| l.trim() == header) {
                Some(start) => {
                    let end = lines[start + 1..].iter().position(|l| l.trim_start().starts_with('['));
                    let mut end = end.map_or(lines.len(), |e| start + 1 + e);
                    while end > start + 1 && lines[end - 1].trim().is_empty() {
                        end -= 1;
                    }
                    end
                }
                None => {
                    lines.extend([String::new(), header]);
                    lines.len()
                }
            };
            lines.splice(at..at, s.entry().lines().map(str::to_owned));
        }
        added.then(|| lines.join("\n") + "\n")
    }

    /// What ERPF needs to know, in the format of its README.
    pub fn schema(&self) -> String {
        let quoted = |s: &str| Value::String(s.to_owned()).to_string();
        let mut out = format!("Name = {}\nDescription = {}\nRestart = false\n", quoted(self.name), quoted(self.about));
        for (name, title, text) in self.sections {
            let _ = write!(out, "[Section.{name}]\nLabel = {}\nDescription = {}\n", quoted(title), quoted(text));
        }
        for s in self.settings {
            let _ = write!(out, "[Option.{}.{}]\nLabel = {}\n", s.section, s.key, quoted(s.label));
            let _ = write!(out, "Description = {}\nDefault = {}\n", quoted(s.help), s.written(s.default));
            let _ = match s.kind {
                Kind::Switch => Ok(()),
                Kind::Range { min, max, step } => writeln!(out, "Min = {min:?}\nMax = {max:?}\nStep = {step:?}"),
                Kind::Whole { min, max, step } => writeln!(out, "Min = {min}\nMax = {max}\nStep = {step}"),
                Kind::Choice(list) => {
                    let values: Vec<_> = list.iter().map(|(v, _)| quoted(v)).collect();
                    let labels: Vec<_> = list.iter().map(|(_, l)| quoted(l)).collect();
                    writeln!(out, "Choices = [{}]\nChoiceLabels = [{}]", values.join(", "), labels.join(", "))
                }
            };
            if s.restart {
                out.push_str("Restart = true\n");
            }
        }
        for preset in self.presets {
            let _ = write!(out, "[[Preset]]\nName = {}\nDescription = {}\n", quoted(preset.name), quoted(preset.help));
            for s in self.settings {
                let value = preset.values.iter().find(|(other, _)| std::ptr::eq(*other, *s)).map_or(s.default, |(_, value)| *value);
                let _ = writeln!(out, "Values.{}.{} = {}", s.section, s.key, s.written(value));
            }
        }
        out
    }
}

/// The functions through which ERPF shows a mod's settings and changes them, and through which the test rig
/// switches them. `$config` is the mod's `static CONFIG: Config`.
#[macro_export]
macro_rules! export_settings {
    ($config:path) => {
        /// See ERPF's `include/ERPF.h`.
        #[unsafe(no_mangle)]
        pub extern "C" fn ERPF_Schema() -> *const std::ffi::c_char {
            static TEXT: std::sync::OnceLock<std::ffi::CString> = std::sync::OnceLock::new();
            TEXT.get_or_init(|| std::ffi::CString::new($config.schema()).unwrap_or_default()).as_ptr()
        }

        /// See ERPF's `include/ERPF.h`.
        ///
        /// # Safety
        /// The arguments are null-terminated strings.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn ERPF_OnConfigChanged(
            _path: *const std::ffi::c_char,
            section: *const std::ffi::c_char,
            key: *const std::ffi::c_char,
            _value: *const std::ffi::c_char,
        ) -> i32 {
            // SAFETY: the caller passes null-terminated strings.
            let [section, key] = [section, key].map(|s| unsafe { std::ffi::CStr::from_ptr(s) }.to_string_lossy());
            $config.reload();
            let setting = $config.settings.iter().find(|s| s.section == section && s.key == key);
            i32::from(setting.is_some_and(|s| !s.restart))
        }

        /// For the test rig: changes "Section.Key" for this session only. Returns 1 if that is possible.
        ///
        /// # Safety
        /// The arguments are null-terminated strings.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn elden_set(name: *const std::ffi::c_char, value: *const std::ffi::c_char) -> i32 {
            // SAFETY: the caller passes null-terminated strings.
            let [name, value] = [name, value].map(|s| unsafe { std::ffi::CStr::from_ptr(s) }.to_string_lossy());
            i32::from($config.set(&name, &value))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    static ON: Setting = Setting::switch("Main", "On", true).text("On", "Turns it on.");
    static SIZE: Setting = Setting::range("Main", "Size", 1.0, 0.5, 2.0, 0.1).text("Size", "How large.");
    static MODE: Setting =
        Setting::choice("Other", "Mode", 1, &[("a", "First"), ("b", "Second")]).text("Mode", "Which.").after_restart();
    static CONFIG: Config =
        Config { name: "Test", about: "A test.", settings: &[&ON, &SIZE, &MODE], sections: &[("Main", "Main things", "")], presets: &[Preset { name: "Small", help: "", values: &[(&SIZE, 1.0)] }] };

    #[test]
    fn choices_that_are_numbers_need_no_quotes() {
        static FINE: Setting = Setting::choice("Other", "Fine", 0, &[("game", "Own"), ("8192", "8192")]);
        assert_eq!(FINE.from_toml(&Value::Integer(8192)), Some(1.0));
        assert_eq!(FINE.from_toml(&Value::String("8192".into())), Some(1.0));
        assert_eq!(FINE.from_toml(&Value::Integer(4096)), None);
    }

    #[test]
    fn default_file_reads_back() {
        let table = CONFIG.default_file().parse::<Table>().unwrap();
        for s in CONFIG.settings {
            assert_eq!(s.from_toml(&table[s.section][s.key]), Some(s.default), "{}", s.key);
        }
        assert!(CONFIG.with_missing(&CONFIG.default_file()).is_none());
    }

    #[test]
    fn adds_what_is_missing() {
        let old = "# Mine\n[Main]\nOn = false # why not\n\n[Extra]\nx = 1\n";
        let new = CONFIG.with_missing(old).unwrap();
        assert!(new.starts_with("# Mine\n[Main]\nOn = false # why not\n# How large.\n# 0.5 to 2, default 1\nSize = 1.0\n\n[Extra]\nx = 1\n"));
        assert!(new.ends_with("[Other]\n# Which.\n# \"a\", \"b\"\n# Takes effect after a restart.\nMode = \"b\"\n"));
        assert!(CONFIG.with_missing(&new).is_none());
    }

    #[test]
    fn schema_is_toml() {
        let schema = CONFIG.schema().parse::<Table>().unwrap();
        assert_eq!(schema["Option"]["Other"]["Mode"]["ChoiceLabels"][1].as_str(), Some("Second"));
        assert_eq!(schema["Option"]["Main"]["Size"]["Max"].as_float(), Some(2.0));
        let preset = &schema["Preset"][0]["Values"];
        assert_eq!((preset["Main"]["Size"].as_float(), preset["Other"]["Mode"].as_str()), (Some(1.0), Some("b")));
    }

    #[test]
    fn values_are_kept_in_range() {
        assert_eq!(SIZE.from_toml(&Value::Float(9.0)), Some(2.0));
        assert_eq!(SIZE.from_toml(&Value::Integer(1)), Some(1.0));
        assert_eq!(MODE.from_toml(&Value::String("A".into())), Some(0.0));
        assert_eq!(MODE.from_toml(&Value::String("c".into())), None);
    }
}
