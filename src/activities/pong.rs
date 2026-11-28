use serde::Serialize;
use serde_json::{Value, json};

const STEP: f64 = 1.0 / 60.0;
const PADDLE_X: f64 = 0.04;
const PADDLE_WIDTH: f64 = 0.015;
const PADDLE_HEIGHT: f64 = 0.18;
const PADDLE_SPEED: f64 = 0.85;
const BALL_RADIUS: f64 = 0.012;
const WINNING_SCORE: u8 = 5;

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Waiting,
    Running,
    Finished,
}

#[derive(Serialize)]
struct Ball {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
}

pub struct Pong {
    status: Status,
    tick: u64,
    ball: Ball,
    paddles: [f64; 2],
    score: [u8; 2],
}

impl Default for Pong {
    fn default() -> Self {
        Self {
            status: Status::Waiting,
            tick: 0,
            ball: Ball {
                x: 0.5,
                y: 0.5,
                vx: 0.0,
                vy: 0.0,
            },
            paddles: [0.5; 2],
            score: [0; 2],
        }
    }
}

impl Pong {
    pub fn is_running(&self) -> bool {
        self.status == Status::Running
    }

    pub fn snapshot(&self) -> Value {
        json!({
            "status": self.status,
            "tick": self.tick,
            "ball": self.ball,
            "paddles": { "left": self.paddles[0], "right": self.paddles[1] },
            "score": { "left": self.score[0], "right": self.score[1] },
        })
    }

    pub fn set_players(&mut self, ready: bool) {
        self.paddles = [0.5; 2];
        self.status = if self.score.contains(&WINNING_SCORE) {
            Status::Finished
        } else if ready {
            Status::Running
        } else {
            Status::Waiting
        };
        self.serve();
    }

    pub fn reset(&mut self, ready: bool) {
        self.score = [0; 2];
        self.set_players(ready);
    }

    fn serve(&mut self) {
        let running = self.status == Status::Running;
        let direction = if (self.score[0] + self.score[1]) % 2 == 0 {
            1.0
        } else {
            -1.0
        };
        self.ball = Ball {
            x: 0.5,
            y: 0.5,
            vx: if running { direction * 0.55 } else { 0.0 },
            vy: if running { 0.22 } else { 0.0 },
        };
    }

    pub fn step(&mut self, axes: [i8; 2]) {
        if self.status != Status::Running {
            return;
        }
        self.tick += 1;
        for (paddle, axis) in self.paddles.iter_mut().zip(axes) {
            *paddle = (*paddle + f64::from(axis.clamp(-1, 1)) * PADDLE_SPEED * STEP)
                .clamp(PADDLE_HEIGHT / 2.0, 1.0 - PADDLE_HEIGHT / 2.0);
        }

        let old_x = self.ball.x;
        self.ball.x += self.ball.vx * STEP;
        self.ball.y += self.ball.vy * STEP;
        if self.ball.y < BALL_RADIUS {
            self.ball.y = 2.0 * BALL_RADIUS - self.ball.y;
            self.ball.vy = self.ball.vy.abs();
        } else if self.ball.y > 1.0 - BALL_RADIUS {
            self.ball.y = 2.0 * (1.0 - BALL_RADIUS) - self.ball.y;
            self.ball.vy = -self.ball.vy.abs();
        }

        // Check crossings of the inner paddle faces to avoid repeated bounces.
        let left_face = PADDLE_X + PADDLE_WIDTH / 2.0 + BALL_RADIUS;
        let right_face = 1.0 - left_face;
        let hit = if self.ball.vx < 0.0 && old_x >= left_face && self.ball.x <= left_face {
            Some((0, left_face, 1.0))
        } else if self.ball.vx > 0.0 && old_x <= right_face && self.ball.x >= right_face {
            Some((1, right_face, -1.0))
        } else {
            None
        };
        if let Some((side, face, direction)) = hit {
            let offset = self.ball.y - self.paddles[side];
            if offset.abs() <= PADDLE_HEIGHT / 2.0 + BALL_RADIUS {
                self.ball.x = 2.0 * face - self.ball.x;
                self.ball.vx = direction * (self.ball.vx.abs() * 1.05).min(1.1);
                self.ball.vy = (offset / (PADDLE_HEIGHT / 2.0)).clamp(-1.0, 1.0) * 0.7;
            }
        }

        let scorer = if self.ball.x < -BALL_RADIUS {
            Some(1)
        } else if self.ball.x > 1.0 + BALL_RADIUS {
            Some(0)
        } else {
            None
        };
        if let Some(side) = scorer {
            self.score[side] += 1;
            if self.score[side] == WINNING_SCORE {
                self.status = Status::Finished;
            }
            self.serve();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_and_finished_games_do_not_advance() {
        let mut game = Pong::default();
        let waiting = game.snapshot();
        game.step([1, -1]);
        assert_eq!(game.snapshot(), waiting);
        game.set_players(true);
        game.step([1, -1]);
        assert_eq!(game.tick, 1);
        assert!(game.ball.x > 0.5);
        assert!(game.paddles[0] > 0.5);
        assert!(game.paddles[1] < 0.5);
    }

    #[test]
    fn slot_changes_restart_serve_and_retain_score() {
        let mut game = Pong::default();
        game.set_players(true);
        game.score = [2, 3];
        game.step([1, -1]);
        game.set_players(false);
        assert_eq!(game.snapshot()["status"], "waiting");
        assert_eq!(game.score, [2, 3]);
        assert_eq!(game.ball.vx, 0.0);
        assert_eq!(game.paddles, [0.5; 2]);
        game.set_players(true);
        assert_eq!(game.ball.x, 0.5);
        assert_ne!(game.ball.vx, 0.0);
        game.reset(false);
        assert_eq!(game.score, [0; 2]);
        assert_eq!(game.snapshot()["status"], "waiting");
    }

    #[test]
    fn paddles_stay_in_bounds_and_neutral_input_stops_motion() {
        let mut game = Pong::default();
        game.set_players(true);
        for _ in 0..120 {
            game.step([-1, 1]);
        }
        assert_eq!(
            game.paddles,
            [PADDLE_HEIGHT / 2.0, 1.0 - PADDLE_HEIGHT / 2.0]
        );
        let before = game.paddles;
        game.step([0, 0]);
        assert_eq!(game.paddles, before);
    }

    #[test]
    fn ball_reflects_off_walls_and_both_paddles() {
        let mut game = Pong::default();
        game.set_players(true);
        for (y, vy) in [(BALL_RADIUS, -0.5), (1.0 - BALL_RADIUS, 0.5)] {
            game.ball = Ball {
                x: 0.5,
                y,
                vx: 0.55,
                vy,
            };
            game.step([0, 0]);
            assert_eq!(game.ball.vy, -vy);
            assert!((BALL_RADIUS..=1.0 - BALL_RADIUS).contains(&game.ball.y));
        }
        let face = PADDLE_X + PADDLE_WIDTH / 2.0 + BALL_RADIUS;
        for (x, vx) in [(face + 0.001, -0.55), (1.0 - face - 0.001, 0.55)] {
            game.ball = Ball {
                x,
                y: 0.54,
                vx,
                vy: 0.0,
            };
            game.step([0, 0]);
            assert_ne!(game.ball.vx.signum(), vx.signum());
            assert!(game.ball.vy > 0.0);
            assert_eq!(game.score, [0; 2]);
        }
    }

    #[test]
    fn misses_score_once_and_first_to_five_requires_reset() {
        let mut game = Pong::default();
        game.set_players(true);
        for score in 1..=WINNING_SCORE {
            game.ball = Ball {
                x: 1.0 + BALL_RADIUS,
                y: 0.1,
                vx: 0.55,
                vy: 0.0,
            };
            game.step([0, 0]);
            assert_eq!(game.score, [score, 0]);
            assert_eq!(game.ball.x, 0.5);
        }
        assert_eq!(game.snapshot()["status"], "finished");
        let finished = game.snapshot();
        game.step([1, -1]);
        assert_eq!(game.snapshot(), finished);
        game.set_players(false);
        game.set_players(true);
        assert_eq!(game.snapshot()["status"], "finished");
        game.reset(true);
        assert_eq!(game.snapshot()["status"], "running");
        assert_eq!(game.score, [0; 2]);
        game.ball = Ball {
            x: -BALL_RADIUS,
            y: 0.1,
            vx: -0.55,
            vy: 0.0,
        };
        game.step([0, 0]);
        assert_eq!(game.score, [0, 1]);
    }
}
