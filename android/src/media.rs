
use crate::config::log;
use crate::player::{Cmd, FocusEvent, Player};
use jni::objects::{GlobalRef, JClass, JObject, JValue};
use jni::sys::{jint, jlong};
use jni::{JNIEnv, NativeMethod};
use std::ffi::c_void;
use std::sync::mpsc::{channel, sync_channel, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const CLASS_NAME: &str = "io.github.spolzermod.yamusicrs.MediaService";

static PLAYER: OnceLock<Player> = OnceLock::new();
static WAKE: OnceLock<SyncSender<()>> = OnceLock::new();
static CLASS: OnceLock<GlobalRef> = OnceLock::new();

struct Shown {
    id: String,
    playing: bool,
    focus_request: Option<i64>,
    liked: bool,
    has_cover: bool,
    duration: f32,
    position: f32,
    at: Instant,
}

impl Shown {
    fn position_now(&self) -> f32 {
        if self.playing {
            self.position + self.at.elapsed().as_secs_f32()
        } else {
            self.position
        }
    }
}

pub fn changed() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.try_send(());
    }
}

pub fn start(player: Player) {
    if !register() {
        log("шторка: MediaService не загрузился");
        return;
    }
    let _ = PLAYER.set(player.clone());
    let (tx, rx) = sync_channel(1);
    let _ = WAKE.set(tx);
    std::thread::spawn(move || {
        let mut shown: Option<Shown> = None;
        let (cover_tx, cover_rx) = channel::<(String, Option<Vec<u8>>)>();
        let mut cover = (String::new(), None);
        let mut fetching_cover = false;
        while rx.recv().is_ok() {
            let _ = rx.try_recv();
            let s = player.state();
            if let Ok(result) = cover_rx.try_recv() {
                fetching_cover = false;
                if s.track.as_ref().is_some_and(|track| track.id == result.0) {
                    cover = result;
                }
            }
            let Some(t) = s.track else {
                if shown.take().is_some() {
                    hide();
                }
                continue;
            };
            if shown.is_none() && s.media_focus_request.is_none() {
                continue;
            }
            let liked = player.is_liked(&t.id);
            let art = if cover.0 == t.id { cover.1.as_deref() } else { None };
            let same = shown.as_ref().is_some_and(|w| {
                w.id == t.id
                    && w.playing == s.playing
                    && w.focus_request == s.media_focus_request
                    && w.liked == liked
                    && w.has_cover == art.is_some()
                    && w.duration == s.duration
                    && (w.position_now() - s.position).abs() < 2.0
            });
            if !same {
                update(&t, art, s.duration, s.position, s.playing, liked, s.media_focus_request);
                shown = Some(Shown {
                    id: t.id.clone(),
                    playing: s.playing,
                    focus_request: s.media_focus_request,
                    liked,
                    has_cover: art.is_some(),
                    duration: s.duration,
                    position: s.position,
                    at: Instant::now(),
                });
            }
            if !fetching_cover && cover.0 != t.id {
                if let Some(url) = t.cover_url(400) {
                    fetching_cover = true;
                    let tx = cover_tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send((t.id, download(&url)));
                        changed();
                    });
                } else {
                    cover = (t.id, None);
                }
            }
        }
    });
}

fn download(url: &str) -> Option<Vec<u8>> {
    let http = crate::client::media_client()
        .timeout(Duration::from_secs(10))
        .build().ok()?;
    crate::client::download_cover(&http, url).ok()
}

fn register() -> bool {
    crate::sys::with_env(|env, activity| {
        let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        let name = env.new_string(CLASS_NAME)?;
        let class = env
            .call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?
            .l()?;
        let class = JClass::from(class);
        env.register_native_methods(
            &class,
            &[
                NativeMethod { name: "action".into(), sig: "(I)V".into(), fn_ptr: on_action as *mut c_void },
                NativeMethod { name: "seek".into(), sig: "(J)V".into(), fn_ptr: on_seek as *mut c_void },
                NativeMethod { name: "focusChanged".into(), sig: "(JI)V".into(), fn_ptr: on_focus_changed as *mut c_void },
            ],
        )?;
        let global = env.new_global_ref(&class)?;
        let _ = CLASS.set(global);
        Ok(())
    })
    .is_some()
}

fn update(track: &crate::api::Track, cover: Option<&[u8]>, duration: f32, position: f32, playing: bool, liked: bool, focus_request: Option<i64>) {
    let Some(class) = CLASS.get() else { return };
    let ok = crate::sys::with_env(|env, activity| {
        let title = env.new_string(&track.title)?;
        let artists = env.new_string(&track.artists)?;
        let cover = match cover {
            Some(b) => JObject::from(env.byte_array_from_slice(b)?),
            None => JObject::null(),
        };
        let class: &JClass = class.as_obj().into();
        env.call_static_method(
            class,
            "update",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;[BJJZZJ)V",
            &[
                JValue::Object(activity),
                JValue::Object(&title),
                JValue::Object(&artists),
                JValue::Object(&cover),
                JValue::Long((duration * 1000.0) as i64),
                JValue::Long((position * 1000.0) as i64),
                JValue::Bool(playing.into()),
                JValue::Bool(liked.into()),
                JValue::Long(focus_request.unwrap_or(0)),
            ],
        )?;
        Ok(())
    });
    if ok.is_none() {
        log("шторка: update не прошёл");
    }
}

fn hide() {
    let Some(class) = CLASS.get() else { return };
    crate::sys::with_env(|env, _| {
        let class: &JClass = class.as_obj().into();
        env.call_static_method(class, "hide", "()V", &[])?;
        Ok(())
    });
}

extern "system" fn on_action(_env: JNIEnv, _class: JClass, code: jint) {
    let Some(p) = PLAYER.get() else { return };
    match code {
        0 => p.send(Cmd::Play),
        1 => p.send(Cmd::Pause),
        2 => p.send(Cmd::Next),
        3 => p.send(Cmd::Prev),
        4 => {
            if let Some(t) = p.state().track {
                p.send(Cmd::LikeTrack(t, None));
            }
        }
        5 => p.send(Cmd::Dislike(None)),
        _ => {}
    }
}

extern "system" fn on_focus_changed(_env: JNIEnv, _class: JClass, request: jlong, code: jint) {
    let event = match code {
        0 => FocusEvent::Granted,
        1 => FocusEvent::Interrupted,
        2 => FocusEvent::Lost,
        _ => return,
    };
    if let Some(player) = PLAYER.get() {
        player.send(Cmd::MediaFocus(request, event));
    }
}

extern "system" fn on_seek(_env: JNIEnv, _class: JClass, ms: jlong) {
    if let Some(p) = PLAYER.get() {
        p.seek(ms as f32 / 1000.0);
    }
}
