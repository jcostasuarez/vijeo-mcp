//! Pixel-grid hints. A near join is a visual candidate, never an electrical connection.
use super::{BTreeMap, BTreeSet, Emit};

#[derive(Default)]
pub(super) struct Grid {
    fractional: Vec<String>,
    // Orientation, stroke axis, last longitudinal pixel.
    ends: BTreeMap<(bool, i32, i32), String>,
    starts: Vec<(bool, i32, i32, String)>,
}

impl Grid {
    pub(super) fn add(&mut self, name: &str, (x, y): (f64, f64), (u, v): (f64, f64)) {
        let coords = [x, y, u, v];
        if coords.iter().any(|n| !n.is_finite() || n.abs() > 65535.) {
            return;
        }
        if coords.iter().any(|n| (n.round() - n).abs() > 1e-6) {
            self.fractional.push(name.to_owned());
        }
        let [x, y, u, v] = coords.map(|n| n.round() as i32);
        let vertical = x == u;
        // Ignore short ticks and deliberate diagonals.
        if (!vertical && y != v) || (x - u).abs() + (y - v).abs() < 6 {
            return;
        }
        let (axis, a, b) = if vertical { (x, y, v) } else { (y, x, u) };
        self.starts.push((vertical, axis, a.min(b), name.to_owned()));
        self.ends.insert((vertical, axis, a.max(b)), name.to_owned());
    }

    pub(super) fn report(&self, owner: &str, emit: &mut Emit) {
        if !self.fractional.is_empty() {
            let count = self.fractional.len();
            let names = self.fractional[..count.min(32)].join(", ");
            emit(99230, owner, format!("{count} Line object(s) with fractional endpoints. Check pixel rounding: {names}."));
        }
        let mut joins = BTreeSet::new();
        for &(vert, axis, start, ref name) in &self.starts {
            for offset in [-2, -1, 1, 2] {
                for gap in 0..=2 {
                    if let Some(other) = self.ends.get(&(vert, axis + offset, start - gap)) {
                        let dim = if vert { "X" } else { "Y" };
                        joins.insert(format!("{other}/{name} {dim}={} vs {axis}", axis + offset));
                    }
                }
            }
        }
        if !joins.is_empty() {
            let count = joins.len();
            let examples = joins.into_iter().take(16).collect::<Vec<_>>().join(", ");
            emit(99231, owner, format!("{count} possible misaligned line join(s) within 2 px: {examples}. Verify intended axes."));
        }
    }
}

#[test]
fn pixel_alignment() {
    let mut g = Grid::default();
    g.add("top", (79., 98.), (79.18, 72.39));
    g.add("bottom", (78., 100.), (78.44, 173.3));
    let mut codes = vec![];
    g.report("P507", &mut |c, _, _| codes.push(c));
    assert_eq!(codes, [99230, 99231]);
    let mut g = Grid::default();
    g.add("top", (79., 98.), (79., 72.));
    g.add("bottom", (79., 98.), (79., 173.));
    g.add("blade", (60., 80.), (79., 98.));
    g.add("separate", (80., 177.), (80., 191.));
    g.report("P507", &mut |_, _, m| panic!("{m}"));
    g.add("left", (10., 35.), (40., 35.));
    g.add("right", (50., 36.), (41., 36.));
    g.report("P507", &mut |c, _, m| {
        assert_eq!(c, 99231);
        assert!(m.contains("Y=35 vs 36"));
    });
}
