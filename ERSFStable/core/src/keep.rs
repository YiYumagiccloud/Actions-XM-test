//! Whether a picture that was drawn for one position of the camera is still good for another.

/// How the camera stands: the rows of its matrix are its right, its up, its front and its place.
pub type Stand = [[f32; 4]; 4];

/// No picture gets older than this, in seconds.
const OLDEST: f32 = 0.08;
/// In metres.
const MOVED: f32 = 0.25;
/// The cosine of two degrees.
const TURNED: f32 = 0.99939;

pub fn is_sane(stand: &Stand) -> bool {
    stand[..3].iter().all(|r| (r[0] * r[0] + r[1] * r[1] + r[2] * r[2] - 1.0).abs() < 0.01) && stand[3][..3].iter().all(|v| v.abs() < 1e6)
}

/// `then` belongs to the picture, which is `age` seconds old.
pub fn still_good(then: &Stand, now: &Stand, age: f32) -> bool {
    let dot = |i: usize| (0..3).map(|k| then[i][k] * now[i][k]).sum::<f32>();
    let way: f32 = (0..3).map(|k| (then[3][k] - now[3][k]).powi(2)).sum();
    age < OLDEST && way < MOVED * MOVED && dot(0) > TURNED && dot(1) > TURNED && dot(2) > TURNED && is_sane(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Stand = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [5.0, 1.0, -3.0, 1.0]];

    #[test]
    fn keeps_while_nothing_happens() {
        assert!(still_good(&HERE, &HERE, 0.05));
        assert!(!still_good(&HERE, &HERE, 0.09));
    }

    #[test]
    fn a_step_or_a_turn_ends_it() {
        let mut moved = HERE;
        moved[3][0] += 0.1;
        assert!(still_good(&HERE, &moved, 0.0));
        moved[3][2] += 0.3;
        assert!(!still_good(&HERE, &moved, 0.0));
        for (degrees, good) in [(1.0f32, true), (3.0, false), (180.0, false)] {
            let (s, c) = degrees.to_radians().sin_cos();
            let turned = [[c, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0], HERE[3]];
            assert_eq!(still_good(&HERE, &turned, 0.0), good, "{degrees}");
        }
    }

    #[test]
    fn nonsense_is_never_good() {
        let mut odd = HERE;
        odd[1] = [0.0; 4];
        assert!(!still_good(&odd, &odd, 0.0));
        odd[1] = [f32::NAN; 4];
        assert!(!still_good(&HERE, &odd, 0.0));
    }
}
