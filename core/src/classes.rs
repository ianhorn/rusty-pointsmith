//! Class names and display colors. Defaults follow the LP360 class table
//! (ASPRS 0-18 plus LP360's extended classes 19-35) and this app's own Light pole (68) and Construction crane (69);
//! any class number 0-255
//! is valid and can be named/colored via a `classes.csv` override.

use std::path::Path;

#[derive(Clone)]
pub struct ClassTable {
    names: Vec<String>,
    colors: Vec<[u8; 3]>,
}

/// (id, name, rgb). Colors for 2-7, 9, 13-15, 17, 18 are this app's own;
/// the rest follow LP360's palette.
const DEFAULTS: &[(u8, &str, [u8; 3])] = &[
    (0, "Never classified", [170, 170, 170]),
    (1, "Unassigned", [170, 170, 170]),
    (2, "Ground", [150, 100, 50]),
    (3, "Low vegetation", [140, 210, 120]),
    (4, "Medium vegetation", [70, 180, 70]),
    (5, "High vegetation", [20, 120, 40]),
    (6, "Building", [230, 60, 60]),
    (7, "Low point (noise)", [255, 0, 255]),
    (8, "Reserved", [128, 0, 0]),
    (9, "Water", [60, 120, 230]),
    (10, "Rail", [255, 0, 0]),
    (11, "Road surface", [100, 0, 200]),
    (12, "Reserved", [230, 180, 200]),
    (13, "Wire-guard (shield)", [255, 220, 0]),
    (14, "Wire-conductor (phase)", [255, 220, 0]),
    (15, "Transmission tower", [255, 140, 0]),
    (16, "Wire-structure connector", [240, 240, 0]),
    (17, "Bridge deck", [0, 200, 220]),
    (18, "High noise", [255, 0, 100]),
    (19, "Conveyor", [255, 0, 255]),
    (20, "Ignored ground", [40, 80, 160]),
    (21, "Snow", [130, 20, 200]),
    (22, "Temporal exclusion", [140, 190, 150]),
    (23, "AI ground", [190, 50, 100]),
    (24, "Temporary ground", [80, 200, 250]),
    (25, "Below ground", [60, 70, 100]),
    (26, "Statistical ground noise", [160, 160, 160]),
    (27, "Vehicles", [0, 128, 255]),
    (28, "Roof objects", [60, 60, 230]),
    (29, "Walls", [140, 125, 100]),
    (30, "Fences", [200, 100, 20]),
    (31, "Tree trunks", [90, 100, 140]),
    (32, "Fallen trees", [20, 130, 130]),
    (33, "Insulator", [170, 170, 0]),
    (34, "Guy wire", [200, 190, 170]),
    (35, "Jumper wire", [255, 170, 0]),
    (68, "Light pole", [200, 255, 50]),
    (69, "Construction crane", [255, 100, 0]),
];

impl Default for ClassTable {
    fn default() -> Self {
        let mut names: Vec<String> = (0..=255).map(|c| format!("Class {c}")).collect();
        let mut colors = vec![[90u8, 90, 90]; 256];
        for name in &mut names[19..=63] {
            *name = "Reserved".into();
        }
        for &(id, name, rgb) in DEFAULTS {
            names[id as usize] = name.into();
            colors[id as usize] = rgb;
        }
        Self { names, colors }
    }
}

impl ClassTable {
    pub fn name(&self, class: u8) -> &str {
        &self.names[class as usize]
    }

    pub fn color(&self, class: u8) -> [u8; 3] {
        self.colors[class as usize]
    }

    /// Name and color a class.
    pub fn set(&mut self, class: u8, name: &str, color: [u8; 3]) {
        self.names[class as usize] = name.to_string();
        self.colors[class as usize] = color;
    }

    /// `"27 Vehicles"`, for menus.
    pub fn label(&self, class: u8) -> String {
        format!("{class} {}", self.name(class))
    }

    /// Classes worth offering in menus: everything with a real name, plus any
    /// extra class numbers passed in (e.g. those present in the loaded file).
    pub fn menu_classes(&self, extra: impl IntoIterator<Item = u8>) -> Vec<u8> {
        let mut v: Vec<u8> = (0..=255u8)
            .filter(|&c| {
                let n = self.name(c);
                n != "Reserved" && !n.starts_with("Class ")
            })
            .collect();
        v.extend(extra);
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Apply overrides from lines of `id,name,r,g,b` (name/color optional;
    /// `#` starts a comment). Returns the number of classes changed.
    pub fn apply_csv(&mut self, text: &str) -> usize {
        let mut n = 0;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            let Some(id) = f.first().and_then(|s| s.parse::<u8>().ok()) else {
                continue;
            };
            if let Some(name) = f.get(1).filter(|s| !s.is_empty()) {
                self.names[id as usize] = name.to_string();
            }
            if f.len() >= 5
                && let (Ok(r), Ok(g), Ok(b)) = (f[2].parse(), f[3].parse(), f[4].parse())
            {
                self.colors[id as usize] = [r, g, b];
            }
            n += 1;
        }
        n
    }

    pub fn load_csv(&mut self, path: impl AsRef<Path>) -> std::io::Result<usize> {
        Ok(self.apply_csv(&std::fs::read_to_string(path)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let mut t = ClassTable::default();
        assert_eq!(t.name(27), "Vehicles");
        assert_eq!(t.name(28), "Roof objects");
        assert_eq!(t.name(36), "Reserved");
        assert_eq!(t.name(68), "Light pole");
        assert_eq!(t.color(68), [200, 255, 50]);
        assert_eq!(t.name(69), "Construction crane");
        assert_eq!(t.color(69), [255, 100, 0]);
        assert!(t.menu_classes([]).contains(&68));
        assert!(t.menu_classes([]).contains(&69));
        assert_eq!(t.name(100), "Class 100");
        assert_eq!(
            t.apply_csv("# comment\n100, Solar panel, 1,2,3\n28,Rooftop equipment\nbad"),
            2
        );
        assert_eq!(t.name(100), "Solar panel");
        assert_eq!(t.color(100), [1, 2, 3]);
        assert_eq!(t.name(28), "Rooftop equipment");
        assert!(t.menu_classes([100]).contains(&100));
        assert!(!t.menu_classes([]).contains(&36));
    }
}
