//! Grid data shares Net's in-flight requests with the navigation preview.
use super::*;
use crate::net::GridData;

fn request_key(key: &str, popular: bool) -> Option<String> {
    match key.split(':').next()? {
        "label-releases" if popular => Some(format!("grid-popular:{key}")),
        "tag" | "nm-category" | "shelf" | "playlists" | "albums" | "label" |
        "label-releases" | "label-artists" | "ar-studio" | "ar-albums" | "ar-compilations" |
        "ar-similar" | "entities" | "disliked-artists" | "my-artists" => Some(format!("grid:{key}")),
        _ => None,
    }
}

impl Ctx {
    fn grid_data(&self, net: &Net, key: &str, consume: bool) -> Option<Result<GridData, String>> {
        let popular = self.st.borrow().grid_key.as_deref() == Some(key)
            && self.ui().global::<App>().get_grid_label_popular();
        if let Some(request) = request_key(key, popular) {
            let result = net.get(&request)?;
            // This cache bridges navigation and rendering only. Refresh a
            // listener's shelves when they come back after editing a playlist.
            if consume { net.forget(&request); }
            return Some(result.and_then(|data| match &*data {
                Data::Grid(grid) => Ok(grid.clone()),
                _ => Err("Не удалось загрузить раздел".into()),
            }));
        }
        if is_search_shelf(key) {
            return Some(net.get("search-landing")?.and_then(|data| {
                let Data::SearchLanding(data) = data.as_ref() else { return Err("Не удалось загрузить раздел".into()) };
                let cards = match key {
                    "search-mixes" => &data.mixes,
                    "search-missed" => &data.missed,
                    "search-newpl" => &data.new_playlists,
                    _ => &data.history,
                };
                Ok(GridData::single(cards.clone()))
            }));
        }
        let block = key.split(':').next().unwrap_or_default();
        let cards = self.st.borrow().cards.get(block).cloned().unwrap_or_default();
        Some(Ok(GridData::single(cards)))
    }

    pub(super) fn grid_covers(&self, net: &Net, key: &str, width: f32, rows: usize) -> Option<Vec<(String, u32)>> {
        let grid = self.grid_data(net, key, false)?;
        let mut covers = Vec::new();
        if key == "my-artists" {
            if let Ok(data) = net.get("collection")? {
                if let Data::Collection(c) = &*data {
                    let px = self.size_for(191.0);
                    for artist in c.top_artists.iter().take(1 + (width / 200.0) as usize) {
                        if let Some(uri) = &artist.artist.cover {
                            covers.push((crate::api::pic(uri, px), px));
                        }
                    }
                }
            }
        }
        if let Ok(grid) = grid {
            let label = key.starts_with("label:");
            for (_, cards) in grid.tabs.iter().take(if label { 2 } else { 1 }) {
                covers.extend(self.card_batch(cards, key, width, rows));
            }
        }
        Some(covers)
    }

    fn card_batch(&self, cards: &[Card], key: &str, width: f32, rows: usize) -> Vec<(String, u32)> {
        let (css, kind_rows): (f32, usize) = match key {
            "my-artists" => (178.0, 2),
            "search-mixes" => (112.0, (rows / 4).max(2)),
            _ if key.starts_with("label:") => (191.0, 1),
            _ => (204.0, (rows / 5).max(2)),
        };
        let columns = (width / (css + 16.0)).ceil().max(2.0) as usize;
        let mut paths = Vec::new();
        for card in cards.iter().take((columns * kind_rows).min(40)) {
            for (slot, uri) in card.covers.iter().take(3).enumerate() {
                let px = self.size_for(if slot == 0 { css } else { css * 0.6 });
                paths.push((crate::api::pic(uri, px), px));
            }
        }
        paths
    }

    pub(super) fn refresh_grid(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(key) = self.st.borrow().grid_key.clone() else { return };
        let title = self.st.borrow().grid_titles.get(&key).cloned().unwrap_or_default();
        app.set_grid_title(title.into());
        app.set_grid_tabs(ModelRc::default());
        app.set_grid_cards(ModelRc::default());
        app.set_grid_create(false);
        app.set_grid_label(key.starts_with("label:"));
        app.set_grid_mix(key == "search-mixes");
        app.set_grid_status(SharedString::new());
        app.set_grid_loading(true);
        app.set_grid_label_sortable(key.starts_with("label-releases:"));
        app.set_grid_label_releases(ModelRc::default());
        app.set_grid_label_artists(ModelRc::default());
        {
            let mut st = self.st.borrow_mut();
            st.grid.clear();
            st.grid_tab = 0;
        }
        self.finish_grid();
    }

    pub(super) fn finish_grid(self: &Rc<Self>) {
        let (Some(key), Some(net)) = ({
            let st = self.st.borrow();
            (st.grid_key.clone(), st.net.clone())
        }) else { return };
        let Some(result) = self.grid_data(&net, &key, true) else { return };
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_grid_loading(false);
        let Ok(grid) = result else {
            app.set_page_error(crate::i18n::tr("Не удалось загрузить раздел").into());
            return;
        };
        if app.get_grid_label() {
            let mut cards = grid.tabs.into_iter().map(|(_, cards)| cards);
            app.set_grid_label_releases(self.card_model("label-releases", &cards.next().unwrap_or_default(), 191.0));
            app.set_grid_label_artists(self.card_model("label-artists", &cards.next().unwrap_or_default(), 191.0));
        } else {
            if let Some(title) = grid.title {
                app.set_grid_title(title.as_str().into());
                self.st.borrow_mut().grid_titles.insert(key, title);
            }
            self.st.borrow_mut().grid = grid.tabs;
            self.show_grid_tab();
        }
    }

    pub(super) fn select_grid_tab(self: &Rc<Self>, tab: usize) {
        let (width, rows) = self.viewport_dimensions();
        let (key, covers) = {
            let st = self.st.borrow();
            let Some(key) = st.grid_key.clone() else { return };
            let Some((_, cards)) = st.grid.get(tab) else { return };
            let covers = self.card_batch(cards, &key, width, rows);
            (key, covers)
        };
        self.st.borrow_mut().grid_tab = tab;
        self.after_covers(covers, move |c| {
            let st = c.st.borrow();
            if c.ui().global::<App>().get_page() == Page::Grid && st.grid_key.as_ref() == Some(&key) && st.grid_tab == tab {
                drop(st);
                c.show_grid_tab();
            }
        });
    }

    pub(super) fn refresh_my_artists(self: &Rc<Self>) {
        self.show_my_top();
        let ui = self.ui();
        let app = ui.global::<App>();
        if !app.get_page_error().is_empty() || self.st.borrow().cards.contains_key("my-artists") { return; }
        let Some(net) = self.st.borrow().net.clone() else { return };
        let Some(result) = self.grid_data(&net, "my-artists", true) else { return };
        let Ok(data) = result else {
            app.set_page_error(crate::i18n::tr("Не удалось загрузить исполнителей").into());
            return;
        };
        let cards = data.tabs.into_iter().next().map(|(_, cards)| cards).unwrap_or_default();
        app.set_my_artists(self.card_model("my-artists", &cards, 178.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_label_releases_depend_on_current_sort_order() {
        let releases = "label-releases:77";
        assert_ne!(request_key(releases, true), request_key(releases, false));
        assert_eq!(request_key("label:77", true), request_key("label:77", false));
        assert_eq!(request_key("my-artists", true), request_key("my-artists", false));
        assert!(request_key("landing-123", true).is_none());
        assert!(request_key("search-history", false).is_none());
    }
}
