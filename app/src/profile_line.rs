//! The classification line drawn in the profile view.

/// Vertices as `[distance, elevation]`. The line always runs left to right, because
/// "above" and "below" need one height at each distance, but the order the vertices
/// were clicked in is kept too, so Backspace can take back the last one.
#[derive(Default)]
pub struct ProfileLine {
    /// Sorted by distance.
    points: Vec<[f32; 2]>,
    /// The same vertices, oldest click first.
    clicks: Vec<[f32; 2]>,
}

impl ProfileLine {
    pub fn points(&self) -> &[[f32; 2]] {
        &self.points
    }

    /// Add a vertex where it belongs from left to right.
    pub fn add(&mut self, p: [f32; 2]) {
        let i = self.points.partition_point(|v| v[0] < p[0]);
        self.points.insert(i, p);
        self.clicks.push(p);
    }

    /// Remove the vertex that was clicked last.
    pub fn remove_last(&mut self) {
        if let Some(p) = self.clicks.pop()
            && let Some(i) = self.points.iter().position(|v| *v == p)
        {
            self.points.remove(i);
        }
    }

    /// Move vertex `i`. It stops at its neighbors, so it keeps its place in the line.
    pub fn move_to(&mut self, i: usize, mut p: [f32; 2]) {
        let Some(&old) = self.points.get(i) else {
            return;
        };
        if i > 0 {
            p[0] = p[0].max(self.points[i - 1][0]);
        }
        if let Some(next) = self.points.get(i + 1) {
            p[0] = p[0].min(next[0]);
        }
        self.points[i] = p;
        if let Some(c) = self.clicks.iter_mut().find(|c| **c == old) {
            *c = p;
        }
    }

    pub fn clear(&mut self) {
        self.points.clear();
        self.clicks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line() -> ProfileLine {
        let mut l = ProfileLine::default();
        for p in [[5.0, 1.0], [9.0, 2.0], [1.0, 3.0]] {
            l.add(p);
        }
        l
    }

    #[test]
    fn vertices_run_left_to_right() {
        assert_eq!(line().points(), [[1.0, 3.0], [5.0, 1.0], [9.0, 2.0]]);
    }

    #[test]
    fn backspace_follows_click_order() {
        let mut l = line();
        l.remove_last();
        assert_eq!(l.points(), [[5.0, 1.0], [9.0, 2.0]]);
        l.remove_last();
        assert_eq!(l.points(), [[5.0, 1.0]]);
    }

    #[test]
    fn a_moved_vertex_stays_between_its_neighbors() {
        let mut l = line();
        l.move_to(1, [20.0, 7.0]);
        assert_eq!(l.points(), [[1.0, 3.0], [9.0, 7.0], [9.0, 2.0]]);
        l.move_to(1, [4.0, 6.0]);
        // Still the first one clicked, so it is the last to go.
        l.remove_last();
        l.remove_last();
        assert_eq!(l.points(), [[4.0, 6.0]]);
    }
}
