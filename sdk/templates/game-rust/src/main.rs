//! Snake: a small game for VEILOS, to start your own from.
//!
//! Every game has the same shape: events in, a step of the world at a fixed
//! rate, a picture out. Here that is `on_event`, `step` and `draw`, called
//! from the loop in `main`. `sdk/docs/games.md` explains each part.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use veil::draw::{rgb, rgba, Canvas, Rng, CHAR_H, CHAR_W};
use veil::sound::Sound;
use veil::ui::{Event, Pointer, Value, Window};
use veil::{fs, sys};

veil::main!(main);

const COLS: i32 = 24;
const ROWS: i32 = 16;
const BEST_FILE: &str = "best.txt";

type Cell = (i32, i32);

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ready,
    Playing,
    Paused,
    Over,
}

/// Made from notes; `Sound::from_wav(&fs::read("eat.wav")?)` plays a file
/// instead.
struct Sounds {
    eat: Option<Sound>,
    turn: Option<Sound>,
    over: Option<Sound>,
}

/// A game goes on without a sound that can't be played.
fn play(sound: &Option<Sound>, volume: u32) {
    if let Some(s) = sound {
        let _ = s.play(volume);
    }
}

struct Game {
    win: Window,
    canvas: Canvas,
    rng: Rng,
    sounds: Sounds,
    state: State,
    /// The head first.
    snake: VecDeque<Cell>,
    going: Cell,
    /// Turns pressed, not yet taken (two at most).
    turns: VecDeque<Cell>,
    food: Cell,
    score: i64,
    best: i64,
}

impl Game {
    fn new(win: Window) -> Game {
        let best = fs::read_to_string(BEST_FILE).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        let mut g = Game {
            win,
            canvas: Canvas::default(),
            rng: Rng::new(sys::clock_ns()),
            sounds: Sounds {
                eat: Sound::tone(520.0, 1040.0, 110).ok(),
                turn: Sound::tone(300.0, 280.0, 35).ok(),
                over: Sound::tone(400.0, 70.0, 600).ok(),
            },
            state: State::Ready,
            snake: VecDeque::new(),
            going: (1, 0),
            turns: VecDeque::new(),
            food: (0, 0),
            score: 0,
            best,
        };
        g.set("best", best);
        g.restart();
        g
    }

    fn set(&self, name: &str, value: i64) {
        let _ = self.win.set(name, Value::Int(value));
    }

    // ---------- the world ----------

    fn set_state(&mut self, state: State) {
        self.state = state;
        let message = match state {
            State::Ready => "Arrows or WASD to start",
            State::Playing => "Space to pause",
            State::Paused => "Paused: space to go on",
            State::Over => "Game over: space to play again",
        };
        let _ = self.win.set("message", Value::Str(message));
    }

    fn restart(&mut self) {
        self.snake = (0..4).map(|i| (COLS / 2 - i, ROWS / 2)).collect();
        self.going = (1, 0);
        self.turns.clear();
        self.score = 0;
        self.set("score", 0);
        self.place_food();
        self.set_state(State::Ready);
    }

    fn place_food(&mut self) {
        loop {
            self.food = (self.rng.range(0, COLS), self.rng.range(0, ROWS));
            if !self.snake.contains(&self.food) {
                return;
            }
        }
    }

    fn game_over(&mut self) {
        self.set_state(State::Over);
        play(&self.sounds.over, 80);
        if self.score > self.best {
            self.best = self.score;
            self.set("best", self.best);
            if let Err(e) = fs::write(BEST_FILE, format!("{}", self.best)) {
                veil::println!("{} wasn't saved: {}", BEST_FILE, e);
            }
        }
    }

    /// One move of the snake.
    fn step(&mut self) {
        if let Some(turn) = self.turns.pop_front() {
            self.going = turn;
        }
        let head = (self.snake[0].0 + self.going.0, self.snake[0].1 + self.going.1);
        let inside = (0..COLS).contains(&head.0) && (0..ROWS).contains(&head.1);
        if !inside || self.snake.contains(&head) {
            return self.game_over();
        }
        self.snake.push_front(head);
        if head != self.food {
            self.snake.pop_back();
            return;
        }
        play(&self.sounds.eat, 70);
        self.score += 1;
        self.set("score", self.score);
        if self.snake.len() as i32 == COLS * ROWS {
            self.game_over();
        } else {
            self.place_food();
        }
    }

    /// Milliseconds between moves: faster as the snake grows.
    fn step_ms(&self) -> u64 {
        150 - 3 * self.score.min(30) as u64
    }

    // ---------- the picture ----------

    fn draw(&mut self) {
        let c = &mut self.canvas;
        // The largest square cell that fits, the board in the middle.
        let cell = (c.width / COLS).min(c.height / ROWS);
        if cell < 2 {
            return; // no size yet, or too small
        }
        let (left, top) = ((c.width - cell * COLS) / 2, (c.height - cell * ROWS) / 2);

        c.clear(rgb(20, 20, 28));
        for y in 0..ROWS {
            for x in 0..COLS {
                let color = if (x + y) & 1 == 1 { rgb(30, 32, 44) } else { rgb(34, 36, 50) };
                c.rect(left + x * cell, top + y * cell, cell, cell, color);
            }
        }
        c.circle(left + self.food.0 * cell + cell / 2, top + self.food.1 * cell + cell / 2, cell * 2 / 5, rgb(240, 90, 90));
        for (i, (x, y)) in self.snake.iter().enumerate() {
            let color = if i == 0 { rgb(120, 235, 160) } else { rgb(70, 190, 120) };
            c.rect(left + x * cell + 1, top + y * cell + 1, cell - 2, cell - 2, color);
        }

        let text = match self.state {
            State::Ready => "SNAKE",
            State::Paused => "PAUSED",
            State::Over => "GAME OVER",
            State::Playing => "",
        };
        if !text.is_empty() {
            let scale = 3;
            c.rect(0, 0, c.width, c.height, rgba(0, 0, 0, 120));
            let (x, y) = ((c.width - text.len() as i32 * CHAR_W * scale) / 2, (c.height - CHAR_H * scale) / 2);
            c.text(x, y, scale, rgb(255, 255, 255), text);
        }
        let _ = c.show(&self.win, "game");
    }

    // ---------- events ----------

    fn turn(&mut self, to: Cell) {
        if self.state == State::Ready {
            self.set_state(State::Playing);
        }
        let last = *self.turns.back().unwrap_or(&self.going);
        // Not back into itself, and nothing for a key held down.
        let along = (to.0 != 0 && last.0 != 0) || (to.1 != 0 && last.1 != 0);
        if self.state == State::Playing && self.turns.len() < 2 && !along {
            self.turns.push_back(to);
            play(&self.sounds.turn, 25);
        }
    }

    /// False: the window was closed.
    fn on_event(&mut self, event: &Event) -> bool {
        match event {
            Event::Close => return false,
            // It has a size, or a new one.
            Event::Canvas { width, height, .. } => self.canvas.resize(*width, *height),
            Event::Key { ch, name } => match (name.as_str(), ch) {
                ("left", _) | (_, Some('a')) => self.turn((-1, 0)),
                ("right", _) | (_, Some('d')) => self.turn((1, 0)),
                ("up", _) | (_, Some('w')) => self.turn((0, -1)),
                ("down", _) | (_, Some('s')) => self.turn((0, 1)),
                (_, Some(' ' | '\n' | '\r')) => match self.state {
                    State::Playing => self.set_state(State::Paused),
                    State::Over => self.restart(),
                    _ => self.set_state(State::Playing),
                },
                _ => {}
            },
            Event::Pointer { action: Pointer::Press, .. } if self.state == State::Over => self.restart(),
            Event::Error(e) => veil::println!("ui: {}", e),
            _ => {}
        }
        true
    }
}

fn main() -> i32 {
    let win = match Window::open("", 560, 440) {
        Ok(w) => w,
        Err(e) => {
            veil::println!("The window didn't open: {}", e);
            return 1;
        }
    };
    let mut game = Game::new(win);
    let mut next = sys::now_ms();
    loop {
        // Sleep until an event or the next step, whichever is first. With
        // nothing moving there is no next step: wait for ever, so a paused
        // game uses no CPU.
        let playing = game.state == State::Playing;
        let wait = playing.then(|| next.saturating_sub(sys::now_ms()));
        let got = match game.win.next_event(wait) {
            Ok(r) => Some(r.event),
            Err(e) if e.0 == veil::abi::status::TIMEOUT => None,
            Err(_) => break, // the window is gone
        };
        if got.as_ref().is_some_and(|e| !game.on_event(e)) {
            break;
        }
        let now = sys::now_ms();
        if game.state != State::Playing {
            next = now + game.step_ms();
        } else if now >= next {
            game.step();
            // Held up: don't race to catch up.
            next = (next + game.step_ms()).max(now);
        } else if matches!(got, Some(Event::Key { .. } | Event::KeyDown { .. } | Event::KeyUp { .. })) {
            continue; // a turn shows with the next step
        }
        game.draw();
    }
    0
}
