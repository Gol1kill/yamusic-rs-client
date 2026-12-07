
use super::*;

const HOLD: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Spot {
    y: f32,
    carousels: HashMap<String, i32>,
}

pub(super) type Visit = ((Page, Option<String>), Spot);

thread_local! {
    static CAROUSELS: RefCell<HashMap<String, i32>> = RefCell::default();
}

pub(super) fn take(app: &App) -> Spot {
    Spot { y: app.get_scroll_y(), carousels: CAROUSELS.take() }
}

pub(super) fn show(app: &App, spot: Option<Spot>) {
    let hold = spot.is_some();
    let spot = spot.unwrap_or_default();
    CAROUSELS.set(spot.carousels);
    app.set_scroll_y(spot.y);
    app.set_scroll_target(spot.y);
    app.set_scroll_hold(hold);
    let seq = app.get_scroll_seq().wrapping_add(1);
    app.set_scroll_seq(seq);
    if hold {
        Timer::single_shot(HOLD, move || {
            with_ctx(|c| {
                let ui = c.ui();
                let app = ui.global::<App>();
                if app.get_scroll_seq() == seq {
                    app.set_scroll_hold(false);
                }
            })
        });
    }
}

pub(super) fn register(app: &App) {
    app.on_carousel_moved(|key, first| {
        CAROUSELS.with(|c| {
            c.borrow_mut().insert(key.into(), first);
        })
    });
    app.on_carousel_first(|key| CAROUSELS.with(|c| c.borrow().get(key.as_str()).copied().unwrap_or(0)));
}
