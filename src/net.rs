
use crate::api::{Album, Api, Artist, ArtistFull, Card, Collection, Lyrics, Playlist, Res, Search, SearchLanding, Track};
use crate::config::log;
use crate::player::ListKind;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone)]
pub struct ListData {
    pub kind: ListKind,
    pub title: String,
    pub covers: Vec<String>,
    pub tracks: Vec<Track>,
    pub playlist: Option<Playlist>,
    pub album: Option<Album>,
    pub artist: Option<Artist>,
}

#[derive(Clone, Default)]
pub struct GridData {
    pub title: Option<String>,
    pub tabs: Vec<(String, Vec<Card>)>,
}

impl GridData {
    pub fn single(cards: Vec<Card>) -> Self {
        Self { title: None, tabs: vec![(String::new(), cards)] }
    }

    fn fetch(api: &Api, uid: &str, key: &str, popular: bool) -> Res<Self> {
        let (block, arg) = key.split_once(':').unwrap_or((key, ""));
        let mut result = Self::default();
        let cards = match block {
            "tag" | "nm-category" => {
                let (title, cards) = if block == "tag" { api.tag_playlists(arg)? } else { api.nonmusic_category(arg)? };
                result.title = Some(title).filter(|t| !t.is_empty());
                cards
            }
            "shelf" => return Ok(Self { tabs: api.bookshelf()?, ..result }),
            "playlists" | "albums" => {
                let id = if block == "playlists" { "playlists-liked-and-playlists-created" } else { "albums-liked-and-albums-presaved" };
                return Ok(Self { tabs: api.collection_tabs(id)?, ..result });
            }
            "label" => {
                result.tabs.push((String::new(), api.label_albums(arg, 12, false)?));
                api.label_artists(arg, 12)?
            }
            "label-releases" => api.label_albums(arg, 100, popular)?,
            "label-artists" => api.label_artists(arg, 100)?,
            "ar-studio" => api.artist_albums(arg, "discography-albums")?,
            "ar-albums" => api.artist_albums(arg, "direct-albums")?,
            "ar-compilations" => api.artist_albums(arg, "also-albums")?,
            "ar-similar" => api.similar_artists(arg)?,
            "entities" => api.block_entities(arg)?,
            "disliked-artists" => api.disliked_artists(uid)?.iter().map(crate::api::artist_card).collect(),
            "my-artists" => api.liked_artists(uid)?.iter().map(crate::api::artist_card).collect(),
            _ => return Err("Неизвестный раздел".into()),
        };
        result.tabs.push((String::new(), cards));
        Ok(result)
    }
}

#[derive(Clone)]
pub enum Data {
    Grid(GridData),
    Search(Search),
    Artist(ArtistFull),
    SearchLanding(SearchLanding),
    List(ListData),
    Playlists(Vec<Playlist>),
    Lyrics(Lyrics),
    Collection(Collection),
    Skeleton(crate::landing::Skeleton),
    Block(crate::landing::LBlock),
    History(Vec<crate::history::Day>),
}

struct Slot {
    request: Arc<()>,
    data: Option<Result<Arc<Data>, String>>,
    loading: bool,
    refresh_again: bool,
    at: Instant,
}

#[derive(Debug, PartialEq)]
enum Completion {
    Stale,
    Reload,
    Ready,
}

impl Slot {
    fn pending() -> Self {
        Self { request: Arc::new(()), data: None, loading: true, refresh_again: false, at: Instant::now() }
    }

    fn complete(slot: Option<&mut Self>, request: &Arc<()>, result: Result<Arc<Data>, String>) -> Completion {
        // После forget по тому же ключу уже мог начаться другой запрос.
        let Some(slot) = slot.filter(|s| Arc::ptr_eq(&s.request, request)) else {
            return Completion::Stale;
        };
        if std::mem::take(&mut slot.refresh_again) {
            return Completion::Reload;
        }
        if result.is_ok() || !matches!(slot.data, Some(Ok(_))) {
            slot.data = Some(result);
        }
        slot.loading = false;
        Completion::Ready
    }

    fn edit(&mut self) -> Option<&mut Data> {
        self.refresh_again |= self.loading;
        self.data.as_mut()?.as_mut().ok().map(Arc::make_mut)
    }
}

fn set_track_liked(tracks: &mut Vec<Track>, track: &Track, liked: bool) -> bool {
    match (liked, tracks.iter().position(|t| t.id == track.id)) {
        (true, None) => tracks.insert(0, track.clone()),
        (false, Some(i)) => { tracks.remove(i); }
        _ => return false,
    }
    true
}

type Store = Arc<Mutex<HashMap<String, Slot>>>;
pub type Toast = Arc<Mutex<Option<(String, Instant)>>>;
pub type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct Net {
    pub api: Api,
    pub uid: String,
    store: Store,
    notify: Notify,
    pub toast: Toast,
}

pub fn plural(n: u64, one: &str, few: &str, many: &str) -> String {
    let (m10, m100) = (n % 10, n % 100);
    let w = if m10 == 1 && m100 != 11 {
        one
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        few
    } else {
        many
    };
    format!("{} {w}", group_digits(n))
}

pub fn group_digits(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::with_capacity(d.len() + d.len() / 3 * 3);
    for (i, ch) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push('\u{2008}');
        }
        out.push(ch);
    }
    out
}

pub fn tracks_word(n: u64) -> String {
    plural(n, "трек", "трека", "треков")
}

pub fn listeners_word(n: u64) -> String {
    format!("{} в месяц", plural(n, "слушатель", "слушателя", "слушателей"))
}

fn fetch(api: &Api, uid: &str, key: &str) -> Res<Data> {
    let (kind, arg) = key.split_once(':').unwrap_or((key, ""));
    match kind {
        "search" => {
            let (t, text) = arg.split_once(':').unwrap_or(("all", arg));
            api.search(text, t).map(Data::Search)
        }
        "grid" | "grid-popular" => GridData::fetch(api, uid, arg, kind == "grid-popular").map(Data::Grid),
        "artist" => api.artist_full(arg).map(Data::Artist),
        "search-landing" => api.search_landing().map(Data::SearchLanding),
        "album" => api.album(arg).map(|(a, tracks)| {
            Data::List(ListData {
                kind: ListKind::Album,
                title: a.title.clone(),
                covers: a.cover.iter().cloned().collect(),
                tracks,
                playlist: None,
                album: Some(a),
                artist: None,
            })
        }),
        "playlist" => {
            let (owner, k) = arg.split_once(':').ok_or("плохой ключ плейлиста")?;
            api.playlist(owner, k).map(|(p, tracks)| {
                Data::List(ListData {
                    kind: ListKind::Playlist,
                    title: p.title.clone(),
                    covers: p.covers.clone(),
                    tracks,
                    playlist: Some(p),
                    album: None,
                    artist: None,
                })
            })
        }
        "likes" => api.liked_tracks(uid).map(|tracks| {
            Data::List(ListData {
                kind: ListKind::Likes,
                title: "Мне нравится".into(),
                covers: api.likes_cover(uid).into_iter().collect(),
                tracks,
                playlist: None,
                album: None,
                artist: None,
            })
        }),
        "dislikes" => {
            let ids = api.disliked_ids(uid)?;
            let tracks = if ids.is_empty() { Vec::new() } else { api.tracks(&ids)? };
            Ok(Data::List(ListData {
                kind: ListKind::Tracks,
                title: "Мои дизлайки".into(),
                covers: Vec::new(),
                tracks,
                playlist: None,
                album: None,
                artist: None,
            }))
        }
        "new-episodes" => api.new_episodes().map(|(title, tracks)| {
            Data::List(ListData {
                kind: ListKind::Tracks,
                title: if title.is_empty() { "Новые выпуски".into() } else { title },
                covers: Vec::new(),
                tracks,
                playlist: None,
                album: None,
                artist: None,
            })
        }),
        "artist-tracks" | "familiar" => {
            let info = api.get_raw(&format!("/artists/{arg}/info"))?;
            let a = info.get("artist").and_then(crate::api::parse_artist).ok_or("нет данных об исполнителе")?;
            let familiar = kind == "familiar";
            Ok(Data::List(ListData {
                kind: ListKind::Artist,
                title: if familiar { "Знакомое вам".into() } else { a.name.clone() },
                covers: a.cover.iter().cloned().collect(),
                tracks: if familiar { api.artist_familiar(arg)? } else { api.artist_tracks(arg)? },
                playlist: None,
                album: None,
                artist: Some(a),
            }))
        }
        "playlists" => api.playlists(uid).map(Data::Playlists),
        "lyrics" => api.lyrics(arg).map(Data::Lyrics),
        "collection" => api.collection(uid).map(Data::Collection),
        "history" => crate::history::load(api).map(Data::History),
        "skeleton" => {
            let v = api.get_raw(&format!("/landing/skeleton/{arg}?showWizard=false"))?;
            let tabs = v
                .pointer("/blocks")
                .and_then(|b| b.as_array())
                .and_then(|a| a.iter().find_map(|b| b.pointer("/data/source/uri").and_then(|u| u.as_str()).filter(|u| u.ends_with("/tabs"))))
                .and_then(|u| api.get_raw(u).ok());
            Ok(Data::Skeleton(crate::landing::parse_skeleton(&v, tabs.as_ref())))
        }
        "lblock" => {
            let (kind, uri) = arg.split_once('|').ok_or("плохой ключ блока")?;
            let mut block = crate::landing::parse_block(kind, &api.get_raw(uri)?);
            if kind == "DONATIONS" {
                for card in block.cards.iter_mut().filter(|card| {
                    card.covers.is_empty() && !card.extra.is_empty() && card.extra.bytes().all(|id| id.is_ascii_digit())
                }).take(3) {
                    let cover = api.get_raw(&format!("/artists/{}/info", card.extra)).ok()
                        .and_then(|value| crate::api::parse_artist(value.get("artist")?))
                        .and_then(|artist| artist.cover);
                    card.covers.extend(cover);
                }
            }
            Ok(Data::Block(block))
        }
        _ => Err(format!("неизвестный ключ {key}")),
    }
}

impl Net {
    pub fn new(api: Api, uid: String, notify: Notify) -> Self {
        Net { api, uid, store: Default::default(), notify, toast: Default::default() }
    }

    pub(crate) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.store, &other.store)
    }

    pub fn get(&self, key: &str) -> Option<Result<Arc<Data>, String>> {
        let mut st = self.store.lock().unwrap();
        if let Some(s) = st.get_mut(key) {
            s.at = Instant::now();
            return s.data.clone();
        }
        let slot = Slot::pending();
        let request = slot.request.clone();
        st.insert(key.to_string(), slot);
        if st.len() > 80 {
            let oldest = st.iter().filter(|(_, s)| !s.loading).min_by_key(|(_, s)| s.at).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                st.remove(&k);
            }
        }
        drop(st);
        self.load(key, request);
        None
    }

    pub fn peek(&self, key: &str) -> Option<()> {
        self.store.lock().unwrap().contains_key(key).then_some(())
    }

    pub fn refresh(&self, key: &str) {
        let mut st = self.store.lock().unwrap();
        let Some(slot) = st.get_mut(key) else { return };
        if slot.loading {
            slot.refresh_again = true;
            return;
        }
        slot.loading = true;
        if matches!(slot.data, Some(Err(_))) {
            slot.data = None;
        }
        let request = slot.request.clone();
        drop(st);
        self.load(key, request);
    }

    pub fn like_saved(&self, track: &Track, liked: bool) {
        self.update_likes(track, liked, true);
    }

    pub fn clear_errors(&self) {
        self.store.lock().unwrap().retain(|_, slot| slot.loading || !matches!(slot.data, Some(Err(_))));
    }

    pub fn forget(&self, key: &str) {
        self.store.lock().unwrap().remove(key);
    }

    pub(crate) fn dislike_saved(&self, track: &Track) {
        self.forget("dislikes");
        self.update_likes(track, false, false);
    }

    fn update_likes(&self, track: &Track, liked: bool, toggled_like: bool) {
        let mut store = self.store.lock().unwrap();
        for key in ["likes", "collection"] {
            if store.get(key).is_some_and(|s| !s.loading && matches!(s.data, Some(Err(_)))) {
                store.remove(key);
            }
        }
        let full = match store.get_mut("likes").and_then(Slot::edit) {
            Some(Data::List(list)) => {
                let changed = set_track_liked(&mut list.tracks, track, liked);
                Some((changed, list.tracks.iter().take(8).cloned().collect::<Vec<_>>()))
            }
            _ => None,
        };
        let mut refill = false;
        if let Some(Data::Collection(c)) = store.get_mut("collection").and_then(Slot::edit) {
            let was_visible = c.likes_preview.iter().any(|t| t.id == track.id);
            let changed = full.as_ref().map_or(toggled_like, |(changed, _)| *changed);
            if liked && !was_visible && changed {
                c.likes_count += 1;
            } else if !liked && (changed || was_visible) {
                c.likes_count = c.likes_count.saturating_sub(1);
            }
            if let Some((_, preview)) = full {
                c.likes_preview = preview;
            } else {
                set_track_liked(&mut c.likes_preview, track, liked);
                c.likes_preview.truncate(8);
                refill = !liked && (!was_visible || c.likes_preview.len() < c.likes_count.min(8) as usize);
            }
        }
        drop(store);
        (self.notify)();
        if refill {
            if let Ok((count, tracks)) = self.api.collection_likes() {
                let mut store = self.store.lock().unwrap();
                if let Some(Data::Collection(c)) = store.get_mut("collection").and_then(Slot::edit) {
                    c.likes_count = count;
                    c.likes_preview = tracks;
                }
                drop(store);
                (self.notify)();
            }
        }
    }

    fn load(&self, key: &str, request: Arc<()>) {
        let (api, uid, store, notify, key) = (self.api.clone(), self.uid.clone(), self.store.clone(), self.notify.clone(), key.to_string());
        std::thread::spawn(move || loop {
            let res = fetch(&api, &uid, &key).map(Arc::new);
            if let Err(e) = &res {
                let kind = key.split(':').next().unwrap_or("загрузка");
                log(format!("{kind}: {e}"));
            }
            let completion = Slot::complete(store.lock().unwrap().get_mut(&key), &request, res);
            match completion {
                Completion::Reload => continue,
                Completion::Stale => return,
                Completion::Ready => {}
            }
            notify();
            break;
        });
    }

    pub fn say(&self, msg: impl Into<String>) {
        *self.toast.lock().unwrap() = Some((msg.into(), Instant::now()));
        (self.notify)();
    }

    pub fn add_to_playlist(&self, pl: &Playlist, tracks: Vec<Track>, what: String) {
        let (me, pl) = (self.clone(), pl.clone());
        std::thread::spawn(move || match me.api.add_to_playlist(&me.uid, &pl.kind, &tracks) {
            Ok(()) => {
                me.say(format!("«{what}» добавлен в «{}»", pl.title));
                me.refresh(&format!("playlist:{}:{}", pl.uid, pl.kind));
                me.refresh("playlists");
            }
            Err(e) => me.say(format!("Не удалось добавить в плейлист: {e}")),
        });
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_like_updates_open_and_cached_favorites() {
        let track = |i: u32| crate::api::parse_track(&serde_json::json!({"id": i, "title": format!("Track {i}")})).unwrap();
        let tracks: Vec<_> = (1..=12).map(track).collect();
        let net = Net::new(Api::new(""), "test".into(), Arc::new(|| {}));
        let slot = |data| Slot { data: Some(Ok(Arc::new(data))), loading: false, ..Slot::pending() };
        let collection = Collection { likes_count: 12, likes_preview: tracks[..8].to_vec(), ..Default::default() };
        let list = ListData { kind: ListKind::Likes, title: String::new(), covers: vec![], tracks, playlist: None, album: None, artist: None };
        {
            let mut store = net.store.lock().unwrap();
            store.insert("collection".into(), slot(Data::Collection(collection)));
            store.insert("likes".into(), slot(Data::List(list)));
        }
        let snapshot = |key: &str| net.get(key).unwrap().unwrap();
        let open = snapshot("likes");
        for (liked, first, count) in [(true, "99", 13), (true, "99", 13), (false, "1", 12), (false, "1", 12)] {
            net.like_saved(&track(99), liked);
            let (list, collection) = (snapshot("likes"), snapshot("collection"));
            let (Data::List(l), Data::Collection(c)) = (&*list, &*collection) else { panic!("favorites cache") };
            assert!(!Arc::ptr_eq(&list, &open));
            assert_eq!(l.tracks.len(), count);
            assert_eq!(c.likes_count, count as u64);
            assert_eq!(c.likes_preview.len(), 8);
            assert_eq!(c.likes_preview[0].id, first);
            assert!(c.likes_preview.iter().zip(&l.tracks).all(|(a, b)| a.id == b.id));
        }
        net.dislike_saved(&track(2));
        net.dislike_saved(&track(2));
        let (list, collection) = (snapshot("likes"), snapshot("collection"));
        let (Data::List(list), Data::Collection(c)) = (&*list, &*collection) else { unreachable!() };
        assert!(!list.tracks.iter().chain(&c.likes_preview).any(|t| t.id == "2"));
        assert_eq!(c.likes_count, 11);
        let Data::List(original) = &*open else { unreachable!() };
        assert_eq!(original.tracks[0].id, "1");

        net.store.lock().unwrap().remove("likes");
        net.like_saved(&track(77), true);
        let preview = snapshot("collection");
        let Data::Collection(c) = &*preview else { unreachable!() };
        assert_eq!((c.likes_count, c.likes_preview[0].id.as_str()), (12, "77"));
        assert!(net.peek("likes").is_none());
        net.store.lock().unwrap().get_mut("collection").unwrap().loading = true;
        net.like_saved(&track(78), true);
        assert!(net.store.lock().unwrap()["collection"].refresh_again);
    }

    #[test]
    fn forgotten_response_cannot_resurrect_or_replace_a_request() {
        let stale = Slot::pending().request;
        assert_eq!(Slot::complete(None, &stale, Err("offline".into())), Completion::Stale);
        let mut current = Slot::pending();
        assert_eq!(Slot::complete(Some(&mut current), &stale, Err("offline".into())), Completion::Stale);
        assert!(current.loading && current.data.is_none());
    }

    #[test]
    fn retry_discards_only_failed_entries_and_preserves_a_good_snapshot() {
        let net = Net::new(Api::new(""), "test".into(), Arc::new(|| {}));
        let mut active = Slot::pending();
        let request = active.request.clone();
        active.refresh_again = true;
        assert_eq!(Slot::complete(Some(&mut active), &request, Err("stale".into())), Completion::Reload);
        assert!(active.loading && active.data.is_none());
        let data = Arc::new(Data::Playlists(Vec::new()));
        Slot::complete(Some(&mut active), &request, Ok(data.clone()));
        Slot::complete(Some(&mut active), &request, Err("again".into()));
        let mut failed = Slot::pending();
        let request = failed.request.clone();
        Slot::complete(Some(&mut failed), &request, Err("offline".into()));
        {
            let mut store = net.store.lock().unwrap();
            store.insert("done".into(), active);
            store.insert("failed".into(), failed);
            store.insert("loading".into(), Slot::pending());
        }
        net.clear_errors();
        assert!(net.peek("failed").is_none());
        assert!(net.peek("loading").is_some());
        assert!(Arc::ptr_eq(&net.get("done").unwrap().unwrap(), &data));
    }

    #[test]
    fn words() {
        assert_eq!(tracks_word(1), "1 трек");
        assert_eq!(tracks_word(3), "3 трека");
        assert_eq!(tracks_word(11), "11 треков");
        assert_eq!(listeners_word(1964082), "1\u{2008}964\u{2008}082 слушателя в месяц");
    }
}
