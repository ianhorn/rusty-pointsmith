//! The single-key shortcuts the user can change.

use eframe::egui::Key;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Navigate,
    Identify,
    Area,
    Section,
    Classify,
    Measure,
    View3d,
    ViewPlan,
    ViewProfile,
    SwitchLayout,
    Layers,
    Points,
    Imagery,
    Oblique,
    Settings,
    Rgb,
    Intensity,
    EyeDome,
    Grid,
}

/// Each command with its saved identifier, its description and its default key.
const COMMANDS: [(Command, &str, &str, Key); 19] = [
    (Command::Navigate, "navigate", "Navigate tool", Key::V),
    (Command::Identify, "identify", "Identify tool", Key::I),
    (Command::Area, "area", "Area box tool", Key::A),
    (Command::Section, "section", "Section tool", Key::S),
    (Command::Classify, "classify", "Classify tool", Key::C),
    (Command::Measure, "measure", "Measure tool", Key::M),
    (Command::View3d, "view_3d", "3D view", Key::Num1),
    (Command::ViewPlan, "view_plan", "Plan view", Key::Num2),
    (
        Command::ViewProfile,
        "view_profile",
        "Profile view",
        Key::Num3,
    ),
    (
        Command::SwitchLayout,
        "layout",
        "Single or split layout",
        Key::T,
    ),
    (Command::Layers, "layers", "Layers panel", Key::L),
    (Command::Points, "points", "Points panel", Key::F),
    (Command::Imagery, "imagery", "Imagery panel", Key::B),
    (
        Command::Oblique,
        "oblique",
        "Oblique viewer under the mouse",
        Key::O,
    ),
    (Command::Settings, "settings", "Settings window", Key::G),
    (Command::Rgb, "rgb", "RGB colors on or off", Key::R),
    (
        Command::Intensity,
        "intensity",
        "Intensity colors on or off",
        Key::W,
    ),
    (
        Command::EyeDome,
        "eye_dome",
        "Eye-dome lighting on or off",
        Key::E,
    ),
    (Command::Grid, "grid", "Grid panel", Key::D),
];

/// Keys that already do something else, so no command may take them.
const RESERVED: [Key; 15] = [
    Key::Escape,
    Key::Enter,
    Key::Backspace,
    Key::Delete,
    Key::Tab,
    Key::Space,
    Key::F1,
    Key::Questionmark,
    Key::ArrowUp,
    Key::ArrowDown,
    Key::ArrowLeft,
    Key::ArrowRight,
    // With `]` and Shift, the shape and size of the brush and stamp.
    Key::OpenBracket,
    Key::OpenCurlyBracket,
    Key::CloseCurlyBracket,
];

pub fn is_reserved(key: Key) -> bool {
    RESERVED.contains(&key) || key == Key::CloseBracket
}

#[derive(Clone, PartialEq)]
pub struct Keymap {
    /// In the order of `COMMANDS`.
    keys: [Key; COMMANDS.len()],
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            keys: COMMANDS.map(|c| c.3),
        }
    }
}

impl Keymap {
    /// Keys under the right hand, for someone who uses the mouse with the left. The
    /// default keys are under the left hand.
    pub fn left_hand_mouse() -> Self {
        use Command::*;
        let mut map = Self::default();
        for (command, key) in [
            (Navigate, Key::M),
            (Identify, Key::I),
            (Area, Key::Semicolon),
            (Section, Key::L),
            (Classify, Key::Comma),
            (Measure, Key::Period),
            (View3d, Key::Num8),
            (ViewPlan, Key::Num9),
            (ViewProfile, Key::Num0),
            (SwitchLayout, Key::Y),
            (Layers, Key::K),
            (Points, Key::J),
            (Imagery, Key::N),
            (Oblique, Key::O),
            (Settings, Key::H),
            (Rgb, Key::U),
            (Intensity, Key::Num7),
            (EyeDome, Key::P),
            (Grid, Key::Num6),
        ] {
            map.keys[Self::index(command)] = key;
        }
        map
    }

    pub fn commands() -> impl Iterator<Item = (Command, &'static str)> {
        COMMANDS.iter().map(|c| (c.0, c.2))
    }

    fn index(command: Command) -> usize {
        COMMANDS
            .iter()
            .position(|c| c.0 == command)
            .expect("every command is listed")
    }

    pub fn key(&self, command: Command) -> Key {
        self.keys[Self::index(command)]
    }

    /// The key as shown in menus and hints.
    pub fn label(&self, command: Command) -> &'static str {
        self.key(command).symbol_or_name()
    }

    /// Give `command` the key. A command that had it takes over the old key, so no two
    /// commands ever share one. Returns that other command, or `Err` for a reserved key.
    pub fn bind(&mut self, command: Command, key: Key) -> Result<Option<Command>, ()> {
        if is_reserved(key) {
            return Err(());
        }
        let i = Self::index(command);
        let old = self.keys[i];
        let other = self.keys.iter().position(|&k| k == key).filter(|&j| j != i);
        if let Some(j) = other {
            self.keys[j] = old;
        }
        self.keys[i] = key;
        Ok(other.map(|j| COMMANDS[j].0))
    }

    /// The changed bindings as `(command, key name)`, for saving.
    pub fn to_saved(&self) -> Vec<(String, String)> {
        COMMANDS
            .iter()
            .zip(self.keys)
            .filter(|(c, key)| c.3 != *key)
            .map(|(c, key)| (c.1.to_string(), key.name().to_string()))
            .collect()
    }

    /// Defaults with the saved changes applied; anything unknown is ignored.
    pub fn from_saved(saved: &[(String, String)]) -> Self {
        let mut map = Self::default();
        for (id, name) in saved {
            let command = COMMANDS.iter().find(|c| c.1 == id).map(|c| c.0);
            if let (Some(command), Some(key)) = (command, Key::from_name(name)) {
                let _ = map.bind(command, key);
            }
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taking_a_used_key_swaps_the_two() {
        let mut map = Keymap::default();
        assert_eq!(
            map.bind(Command::Navigate, Key::S),
            Ok(Some(Command::Section))
        );
        assert_eq!(map.key(Command::Navigate), Key::S);
        assert_eq!(map.key(Command::Section), Key::V);
        assert_eq!(map.bind(Command::Navigate, Key::Escape), Err(()));
        assert_eq!(map.key(Command::Navigate), Key::S);
    }

    #[test]
    fn the_left_hand_mouse_keys_are_distinct_and_survive_saving() {
        let map = Keymap::left_hand_mouse();
        for (i, key) in map.keys.iter().enumerate() {
            assert!(!is_reserved(*key));
            assert!(!map.keys[..i].contains(key), "{key:?} is used twice");
        }
        assert!(Keymap::from_saved(&map.to_saved()) == map);
    }

    #[test]
    fn changes_survive_saving() {
        let mut map = Keymap::default();
        assert!(map.to_saved().is_empty());
        map.bind(Command::Classify, Key::G).unwrap();
        map.bind(Command::View3d, Key::Num3).unwrap();
        assert!(Keymap::from_saved(&map.to_saved()) == map);
        let junk = [("nothing".to_string(), "G".to_string())];
        assert!(Keymap::from_saved(&junk) == Keymap::default());
    }
}
