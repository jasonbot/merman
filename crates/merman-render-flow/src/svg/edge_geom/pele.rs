//! Corner and S-curve smoothing for Pele-laid-out Flowchart edges.
//!
//! Operation-faithful port of Pele's render-time `routePath` smoothing
//! (pele `src/svg/edges.ts` at 3a2f075, MIT) for the default (non-linear,
//! non-stepped) curve: axis-aligned corners become wide cubic turns and
//! non-aligned segments become S-cubics. Marker trims, the `sideReach`
//! lead-shifting of turns, and stepped routes are not ported: layout points
//! are already final, and stepped curves are refused at admission.
// shortcut: sideReach lead-shifting of turns beside shared markers is not
// ported (moves a turn by at most a few px), upgrade if edge bundles turning
// beside one node side visibly diverge from web pele.

use merman_render_core::LayoutPoint;
use merman_render_core::paint_scene::ScenePathCommand;

// How far the handles of a wide turn reach along its two legs. A little more than a circle's,
// which makes the turn fuller.
const HANDLE: f64 = 0.62;
// The most a stepped route's corner rounds by (Pele's CORNER).
const CORNER: f64 = 12.0;

fn near(ax: f64, ay: f64, bx: f64, by: f64) -> bool {
    (ax - bx).abs() < 0.01 && (ay - by).abs() < 0.01
}

/// `ease` from Pele's layered.ts: the S-curve handle fraction of the across run.
fn ease(across: f64, along: f64) -> f64 {
    let across = across.abs();
    let across = if across == 0.0 { 1.0 } else { across };
    (4.0 * along.abs() / across).clamp(0.25, 0.5)
}

fn sign(value: f64) -> f64 {
    // Math.sign(d) || 1: a zero sign means a zero-length leg, which still turns one way.
    if value == 0.0 { 1.0 } else { value.signum() }
}

/// Smooths a route of absolute points into move/line/cubic commands, rounding every
/// axis-aligned corner and S-bending every non-aligned segment as Pele's `routePath`
/// does for the default curve. `axis` is 0 when the diagram flows vertically (TB/BT)
/// and 1 when it flows horizontally (LR/RL).
pub(in crate::svg) fn pele_smooth_route(
    points: &[LayoutPoint],
    axis: u8,
    stepped: bool,
) -> Option<Vec<ScenePathCommand>> {
    let last = points.len().checked_sub(1)?;
    if last == 0 {
        return None;
    }
    let xs: Vec<f64> = points.iter().map(|point| point.x).collect();
    let ys: Vec<f64> = points.iter().map(|point| point.y).collect();
    let aligned = |i: usize| (xs[i] - xs[i - 1]).abs() < 0.01 || (ys[i] - ys[i - 1]).abs() < 0.01;
    let length = |i: usize| (xs[i] - xs[i - 1]).abs() + (ys[i] - ys[i - 1]).abs();
    // Whether the route turns a corner at point i, from running one way to running the other.
    let turns = |i: usize| {
        i > 0
            && i < last
            && aligned(i)
            && aligned(i + 1)
            && length(i) >= 0.01
            && length(i + 1) >= 0.01
            && ((xs[i] - xs[i - 1]).abs() < 0.01) != ((xs[i + 1] - xs[i]).abs() < 0.01)
    };
    // The way the route heads from point i to point j. Corner legs are always aligned.
    let unit = |i: usize, j: usize| {
        let dx = xs[j] - xs[i];
        let dy = ys[j] - ys[i];
        let len = dx.hypot(dy);
        let len = if len == 0.0 { 1.0 } else { len };
        (dx / len, dy / len)
    };
    let mut commands = Vec::with_capacity(points.len().saturating_mul(2));
    let mut at_x = xs[0];
    let mut at_y = ys[0];
    commands.push(ScenePathCommand::MoveTo([at_x, at_y]));
    for i in 1..=last {
        let x = xs[i];
        let y = ys[i];
        if !aligned(i) {
            // An S between two points not in line, leaving and arriving along the flow.
            let down = axis == 0;
            let along = if down { y - at_y } else { x - at_x };
            let k = along.abs() * ease(if down { x - at_x } else { y - at_y }, along);
            let ux = if down { 0.0 } else { sign(along) * k };
            let uy = if down { sign(along) * k } else { 0.0 };
            commands.push(ScenePathCommand::CubicTo {
                control1: [at_x + ux, at_y + uy],
                control2: [x - ux, y - uy],
                end: [x, y],
            });
            at_x = x;
            at_y = y;
            continue;
        }
        if !turns(i) {
            // A point part of the way along one straight run adds nothing to the path.
            if i < last
                && aligned(i)
                && aligned(i + 1)
                && (x - xs[i - 1]) * (xs[i + 1] - x) + (y - ys[i - 1]) * (ys[i + 1] - y) > 0.0
            {
                continue;
            }
            if !near(x, y, at_x, at_y) {
                commands.push(ScenePathCommand::LineTo([x, y]));
                at_x = x;
                at_y = y;
            }
            continue;
        }
        // How much of the leg before the turn and of the leg after it the turn takes: all of
        // one that ends at a node, and half of one it shares with the next turn.
        let mut before = if turns(i - 1) {
            length(i) / 2.0
        } else {
            length(i)
        };
        let mut after = if turns(i + 1) {
            length(i + 1) / 2.0
        } else {
            length(i + 1)
        };
        if stepped {
            before = before.min(after).min(CORNER);
            after = before;
        }
        let (ux, uy) = unit(i - 1, i);
        let (vx, vy) = unit(i, i + 1);
        let lx = x - ux * before;
        let ly = y - uy * before;
        if !near(lx, ly, at_x, at_y) {
            commands.push(ScenePathCommand::LineTo([lx, ly]));
        }
        at_x = x + vx * after;
        at_y = y + vy * after;
        if stepped {
            commands.push(ScenePathCommand::QuadTo {
                control: [x, y],
                end: [at_x, at_y],
            });
        } else {
            commands.push(ScenePathCommand::CubicTo {
                control1: [
                    x - ux * before * (1.0 - HANDLE),
                    y - uy * before * (1.0 - HANDLE),
                ],
                control2: [
                    x + vx * after * (1.0 - HANDLE),
                    y + vy * after * (1.0 - HANDLE),
                ],
                end: [at_x, at_y],
            });
        }
    }
    Some(commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Suite {
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    struct Case {
        id: String,
        axis: u8,
        points: Vec<[f64; 2]>,
        d: String,
        #[serde(default)]
        stepped: bool,
    }

    // Parses the M/L/C commands Pele's routePath emits for the default curve.
    fn parse_d(d: &str) -> Vec<(char, Vec<f64>)> {
        let mut out = Vec::new();
        let mut command = 'M';
        let mut numbers = String::new();
        let flush = |command: char, numbers: &str, out: &mut Vec<(char, Vec<f64>)>| {
            if numbers.is_empty() {
                return;
            }
            let coords = numbers
                .split([',', ' '])
                .filter(|token| !token.is_empty())
                .map(|token| token.parse::<f64>().unwrap())
                .collect();
            out.push((command, coords));
        };
        for ch in d.chars() {
            if ch.is_ascii_alphabetic() {
                flush(command, &numbers, &mut out);
                numbers.clear();
                command = ch;
            } else {
                numbers.push(ch);
            }
        }
        flush(command, &numbers, &mut out);
        out
    }

    #[test]
    fn pele_route_path_fixtures() {
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/route_path.json"
        ))
        .unwrap();
        let suite: Suite = serde_json::from_str(&raw).unwrap();
        assert!(!suite.cases.is_empty());
        for case in &suite.cases {
            let points: Vec<LayoutPoint> = case
                .points
                .iter()
                .map(|&[x, y]| LayoutPoint { x, y })
                .collect();
            let commands = pele_smooth_route(&points, case.axis, case.stepped).expect(&case.id);
            let expected = parse_d(&case.d);
            assert_eq!(commands.len(), expected.len(), "{}: command count", case.id);
            for (got, (letter, coords)) in commands.iter().zip(expected.iter()) {
                let actual: Vec<f64> = match got {
                    ScenePathCommand::MoveTo(point) => {
                        assert_eq!(*letter, 'M', "{}", case.id);
                        point.to_vec()
                    }
                    ScenePathCommand::LineTo(point) => {
                        assert_eq!(*letter, 'L', "{}", case.id);
                        point.to_vec()
                    }
                    ScenePathCommand::CubicTo {
                        control1,
                        control2,
                        end,
                    } => {
                        assert_eq!(*letter, 'C', "{}", case.id);
                        [control1.as_slice(), control2.as_slice(), end.as_slice()].concat()
                    }
                    ScenePathCommand::QuadTo { control, end } => {
                        assert_eq!(*letter, 'Q', "{}", case.id);
                        [control.as_slice(), end.as_slice()].concat()
                    }
                    other => panic!("{}: unexpected command {other:?}", case.id),
                };
                assert_eq!(actual.len(), coords.len(), "{}: arity", case.id);
                for (actual, expected) in actual.iter().zip(coords.iter()) {
                    // Pele's num() rounds to hundredths; compact keeps thousandths.
                    assert!(
                        (actual - expected).abs() <= 0.011,
                        "{}: {actual} != {expected}",
                        case.id
                    );
                }
            }
        }
    }
}
