
use super::*;

const EPS: f64 = 0.01;

#[derive(Clone, Copy, Debug)]
struct Bezier {
    ax: f64,
    bx: f64,
    cx: f64,
    ay: f64,
    by: f64,
    cy: f64,
}

impl Bezier {
    fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Bezier {
        let (cx, cy) = (3.0 * x1, 3.0 * y1);
        let (bx, by) = (3.0 * (x2 - x1) - cx, 3.0 * (y2 - y1) - cy);
        Bezier { ax: 1.0 - cx - bx, bx, cx, ay: 1.0 - cy - by, by, cy }
    }

    fn ease_in_out(slope: Option<f64>) -> Bezier {
        match slope {
            Some(s) => Bezier::new(0.42, 0.42 * s.clamp(-1000.0, 1000.0), 0.58, 1.0),
            None => Bezier::new(0.42, 0.0, 0.58, 1.0),
        }
    }

    fn x(&self, t: f64) -> f64 {
        ((self.ax * t + self.bx) * t + self.cx) * t
    }

    fn y(&self, t: f64) -> f64 {
        ((self.ay * t + self.by) * t + self.cy) * t
    }

    fn dx(&self, t: f64) -> f64 {
        (3.0 * self.ax * t + 2.0 * self.bx) * t + self.cx
    }

    fn dy(&self, t: f64) -> f64 {
        (3.0 * self.ay * t + 2.0 * self.by) * t + self.cy
    }

    fn solve_x(&self, x: f64) -> f64 {
        let mut t = x;
        for _ in 0..8 {
            let err = self.x(t) - x;
            if err.abs() < 1e-7 {
                return t;
            }
            let d = self.dx(t);
            if d.abs() < 1e-6 {
                break;
            }
            t -= err / d;
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        t = x;
        while lo < hi {
            let v = self.x(t);
            if (v - x).abs() < 1e-7 {
                break;
            }
            if x > v {
                lo = t;
            } else {
                hi = t;
            }
            t = (hi - lo) / 2.0 + lo;
            if hi - lo < 1e-9 {
                break;
            }
        }
        t
    }

    fn value(&self, x: f64) -> f64 {
        self.y(self.solve_x(x.clamp(0.0, 1.0)))
    }

    fn slope(&self, x: f64) -> f64 {
        let t = self.solve_x(x.clamp(0.0, 1.0));
        let (dx, dy) = (self.dx(t), self.dy(t));
        if dx == 0.0 && dy == 0.0 {
            0.0
        } else {
            dy / dx
        }
    }
}

fn max_dim(d: [f64; 2]) -> f64 {
    if d[0].abs() > d[1].abs() {
        d[0]
    } else {
        d[1]
    }
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn segment(delta: [f64; 2]) -> f64 {
    (14.0 - max_dim(delta).abs() / 60.0).clamp(6.0, 12.0) / 60.0
}

fn velocity_bound(velocity: f64, new_delta: [f64; 2]) -> f64 {
    let d = max_dim(new_delta);
    if d.abs() < EPS {
        return 0.0;
    }
    if velocity.abs() < EPS {
        return f64::INFINITY;
    }
    let bound = d / velocity * 2.5;
    if bound < 0.0 {
        f64::INFINITY
    } else {
        bound
    }
}

#[derive(Clone, Debug)]
struct Curve {
    initial: [f64; 2],
    target: [f64; 2],
    timing: Bezier,
    total: f64,
    last_retarget: f64,
}

impl Curve {
    fn new(delta: [f64; 2]) -> Curve {
        Curve { initial: [0.0; 2], target: delta, timing: Bezier::ease_in_out(None), total: segment(delta), last_retarget: 0.0 }
    }

    fn duration(&self) -> f64 {
        self.total
    }

    fn target(&self) -> [f64; 2] {
        self.target
    }

    fn value(&self, t: f64) -> [f64; 2] {
        let duration = self.total - self.last_retarget;
        let t = t - self.last_retarget;
        if duration <= 0.0 || t >= duration {
            return self.target;
        }
        if t <= 0.0 {
            return self.initial;
        }
        let p = self.timing.value(t / duration);
        [self.initial[0] + (self.target[0] - self.initial[0]) * p, self.initial[1] + (self.target[1] - self.initial[1]) * p]
    }

    fn velocity(&self, t: f64) -> f64 {
        let duration = self.total - self.last_retarget;
        let slope = self.timing.slope((t - self.last_retarget) / duration);
        slope * (max_dim(sub(self.target, self.initial)) / duration)
    }

    fn update_target(&mut self, t: f64, new_target: [f64; 2]) {
        let t = t.max(self.last_retarget);
        if max_dim(sub(self.target, new_target)).abs() < EPS {
            self.target = new_target;
            return;
        }
        let current = self.value(t);
        let new_delta = sub(new_target, current);
        if max_dim(new_delta).abs() < EPS {
            self.last_retarget = t;
            self.total = t;
            self.target = new_target;
            return;
        }
        if self.total - self.last_retarget <= 0.0 {
            self.total = t + segment(new_delta);
            self.target = new_target;
            return;
        }
        let velocity = self.velocity(t);
        let new_duration = segment(new_delta).min(velocity_bound(velocity, new_delta));
        if new_duration < EPS {
            self.target = new_target;
            self.total = t;
            return;
        }
        let slope = velocity * (new_duration / max_dim(new_delta));
        self.timing = Bezier::ease_in_out(Some(slope));
        self.initial = current;
        self.target = new_target;
        self.total = t + new_duration;
        self.last_retarget = t;
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Window(slint::LogicalPosition),
    WaveSettings,
}

struct Anim {
    curve: Curve,
    start: Instant,
    target: Target,
    applied: [f64; 2],
}

thread_local! {
    static ANIMATIONS: RefCell<Vec<Anim>> = const { RefCell::new(Vec::new()) };
}

const LINE_PX: f32 = 60.0;

fn line_px(horizontal: bool) -> f32 {
    crate::sys::wheel_px(horizontal).unwrap_or(LINE_PX)
}

pub(super) fn notch(lx: f32, ly: f32) -> bool {
    if lx.fract() != 0.0 || ly.fract() != 0.0 {
        return false;
    }
    let mut target = None;
    let at = keys::cursor();
    with_ctx(|c| {
        if c.lite.get() {
            return;
        }
        let ui = c.ui();
        let app = ui.global::<App>();
        if app.get_wave_settings_open() {
            if ly != 0.0 && ui.invoke_wave_accepts_wheel(at.x, at.y) {
                target = Some(Target::WaveSettings);
            }
        } else {
            target = Some(Target::Window(at));
            app.set_wheel_notch(line_px(false));
        }
    });
    let Some(target) = target else { return false };
    let dx = if matches!(target, Target::WaveSettings) { 0.0 } else { lx * line_px(true) };
    let dy = ly * line_px(false);
    if dx != 0.0 || dy != 0.0 {
        scroll(target, dx, dy);
    }
    true
}

fn scroll(target: Target, dx: f32, dy: f32) {
    let start_animation = ANIMATIONS.with(|animations| {
        let mut animations = animations.borrow_mut();
        let now = Instant::now();
        match animations.last_mut() {
            Some(a) if a.target == target => {
                let t = now.duration_since(a.start).as_secs_f64();
                let target = a.curve.target();
                a.curve.update_target(t, [target[0] + dx as f64, target[1] + dy as f64]);
                false
            }
            _ => {
                let was_idle = animations.is_empty();
                animations.push(Anim { curve: Curve::new([dx as f64, dy as f64]), start: now, target, applied: [0.0; 2] });
                was_idle
            }
        }
    });
    if start_animation {
        request_frame();
    }
}

pub(super) fn cancel() {
    ANIMATIONS.with(|animations| animations.borrow_mut().clear());
}

fn request_frame() {
    if ANIMATIONS.with(|animations| !animations.borrow().is_empty()) {
        with_ctx(|c| c.ui().window().request_redraw());
    }
}

pub(super) fn redraw() {
    let steps = ANIMATIONS.with(|animations| {
        let mut steps = Vec::new();
        let now = Instant::now();
        animations.borrow_mut().retain_mut(|a| {
            let t = now.duration_since(a.start).as_secs_f64();
            let v = a.curve.value(t);
            let [dx, dy] = sub(v, a.applied);
            if dx.abs() > 1e-3 || dy.abs() > 1e-3 {
                steps.push((a.target, dx, dy));
                a.applied = v;
            }
            t < a.curve.duration()
        });
        steps
    });
    for (target, dx, dy) in steps {
        if apply_step(target, dx, dy) {
            cancel();
            return;
        }
    }
    if ANIMATIONS.with(|animations| !animations.borrow().is_empty()) {
        let _ = slint::invoke_from_event_loop(request_frame);
    }
}

fn apply_step(target: Target, dx: f64, dy: f64) -> bool {
    let mut menu_closed = false;
    with_ctx(|c| {
        let ui = c.ui();
        match target {
            Target::WaveSettings => ui.invoke_wave_wheel_step(dy as f32),
            Target::Window(position) => {
                let app = ui.global::<App>();
                let was_menu_open = app.get_menu_open();
                app.set_wheel_smooth(true);
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position, delta_x: dx as f32, delta_y: dy as f32,
                });
                app.set_wheel_smooth(false);
                menu_closed = was_menu_open && !app.get_menu_open();
            }
        }
    });
    menu_closed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn duration_follows_chromium_inverse_delta() {
        assert!(close(Curve::new([0.0, 100.0]).duration(), 12.0 / 60.0, 1e-12));
        assert!(close(Curve::new([0.0, -800.0 / 3.0]).duration(), (14.0 - 800.0 / 3.0 / 60.0) / 60.0, 1e-12));
        assert!(close(Curve::new([0.0, 600.0]).duration(), 6.0 / 60.0, 1e-12));
        assert!(close(Curve::new([0.0, 10.0]).duration(), 12.0 / 60.0, 1e-12));
    }

    #[test]
    fn ease_in_out_shape() {
        let e = Bezier::ease_in_out(None);
        assert!(close(e.value(0.5), 0.5, 1e-6));
        assert!(close(e.value(0.25) + e.value(0.75), 1.0, 1e-6));
        assert!(e.value(0.25) > 0.12 && e.value(0.25) < 0.14, "{}", e.value(0.25));
        let c = Curve::new([0.0, 100.0]);
        assert_eq!(c.value(0.0), [0.0, 0.0]);
        assert!(close(c.value(0.1)[1], 50.0, 1e-4));
        assert_eq!(c.value(0.2), [0.0, 100.0]);
        assert_eq!(c.value(1.0), [0.0, 100.0]);
    }

    #[test]
    fn retarget_keeps_position_and_velocity() {
        let mut c = Curve::new([0.0, 100.0]);
        let t = 0.08;
        let (before, v_before) = (c.value(t), c.velocity(t));
        c.update_target(t, [0.0, 200.0]);
        assert!(close(c.value(t)[1], before[1], 1e-9));
        assert!(close(c.velocity(t), v_before, v_before.abs() * 1e-3), "{} vs {v_before}", c.velocity(t));
        assert_eq!(c.target(), [0.0, 200.0]);
        assert_eq!(c.value(c.duration()), [0.0, 200.0]);
        let mut prev = before[1];
        let mut x = t;
        while x <= c.duration() {
            let y = c.value(x)[1];
            assert!(y >= prev - 1e-9 && y <= 200.0 + 1e-6, "{x}: {y}");
            prev = y;
            x += 0.001;
        }
    }

    #[test]
    fn late_notch_continues_from_old_target() {
        let mut c = Curve::new([0.0, 100.0]);
        let t = c.duration() + 0.05;
        c.update_target(t, [0.0, 200.0]);
        assert_eq!(c.value(t), [0.0, 100.0]);
        assert_eq!(c.value(c.duration()), [0.0, 200.0]);
        assert!(close(c.duration() - t, segment([0.0, 100.0]), 1e-12));
    }

    #[test]
    fn same_target_does_not_restart() {
        let mut c = Curve::new([0.0, 100.0]);
        let total = c.duration();
        c.update_target(0.05, [0.0, 100.0]);
        assert_eq!(c.duration(), total);
    }
}
