//! Desktop gesture filter. Only PCVR streams poses. Camera images never leave Quest.
//! Debounce adjacent fingertips and never re-arm a held pinch after tracking loss.
use crate::room::Hand;
use glam::Vec2;
use orbit_space::Pose;

#[derive(Clone, Copy)]
pub struct Aim {
    pub ray: Pose,
    pub pinch: [bool; 4],
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    WaitForOpen,
    Open,
    Pressed(usize),
}
pub struct Gesture {
    state: State,
    time: f32,
    origin: Option<Pose>,
}
impl Default for Gesture {
    fn default() -> Self {
        Self {
            state: State::WaitForOpen,
            time: 0.,
            origin: None,
        }
    }
}
impl Gesture {
    pub fn update(&mut self, aim: Option<Aim>, dt: f32) -> Hand {
        let Some(Aim { ray, pinch }) = aim else {
            *self = Self::default();
            return Hand::default();
        };
        let mut hand = Hand {
            ray: Some(ray),
            natural: true,
            ..Hand::default()
        };
        let dt = dt.clamp(0., 0.05);
        if !pinch.iter().any(|b| *b) {
            self.time = if self.state == State::WaitForOpen {
                self.time + dt
            } else {
                0.
            };
            if self.state != State::WaitForOpen || self.time >= 0.045 {
                self.state = State::Open;
                self.time = 0.;
            }
            self.origin = None;
            return hand;
        }
        let key = match self.state {
            State::WaitForOpen => {
                self.time = 0.;
                return hand;
            }
            State::Open => {
                if pinch.iter().filter(|b| **b).count() != 1 {
                    return hand;
                }
                let key = pinch.iter().position(|v| *v).unwrap();
                self.state = State::Pressed(key);
                self.origin = Some(ray);
                self.time = 0.;
                key
            }
            State::Pressed(key) if pinch[key] => key,
            State::Pressed(_) => {
                *self = Self::default();
                return hand;
            }
        };
        self.time += dt;
        match key {
            0 => {
                hand.trigger = 1.;
                if let Some(origin) = self.origin {
                    let delta = origin.rotation.conjugate() * (ray.position - origin.position);
                    hand.auxiliary =
                        (Vec2::new(delta.x, delta.y) / 0.12).clamp(Vec2::splat(-1.), Vec2::ONE);
                }
            }
            1 => hand.secondary = true,
            2 => hand.grip = 1.,
            3 if self.time >= 0.28 => hand.toggle = true,
            _ => (),
        }
        hand
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn aim(pinch: [bool; 4]) -> Option<Aim> {
        Some(Aim {
            ray: Pose::default(),
            pinch,
        })
    }
    fn opened() -> Gesture {
        let mut g = Gesture::default();
        for _ in 0..5 {
            g.update(aim([false; 4]), 0.014);
        }
        g
    }
    #[test]
    fn no_ghost_click_on_reacquire_or_finger_change() {
        let mut g = opened();
        let press = aim([true, false, false, false]);
        assert_eq!(g.update(press, 0.014).trigger, 1.);
        assert!(!g.update(aim([false, true, false, false]), 0.014).secondary);
        g.update(None, 0.014);
        for _ in 0..12 {
            assert_eq!(g.update(press, 0.014).trigger, 0.);
        }
        for _ in 0..5 {
            g.update(aim([false; 4]), 0.014);
        }
        assert_eq!(g.update(press, 0.014).trigger, 1.);
    }
    #[test]
    fn separate_grab_click_and_deliberate_menu() {
        let mut g = opened();
        let grab = g.update(aim([false, false, true, false]), 0.014);
        assert!(grab.grip > 0.9 && !grab.secondary && grab.trigger == 0.);
        g.update(aim([false; 4]), 0.014);
        let menu = aim([false, false, false, true]);
        assert!(!g.update(menu, 0.014).toggle);
        for _ in 0..22 {
            g.update(menu, 0.014);
        }
        assert!(g.update(menu, 0.014).toggle);
    }
}
