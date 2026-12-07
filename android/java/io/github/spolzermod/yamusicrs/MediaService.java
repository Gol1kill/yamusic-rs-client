package io.github.spolzermod.yamusicrs;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import java.util.Arrays;
import java.util.Objects;

public class MediaService extends Service {
    static final int PLAY = 0, PAUSE = 1, NEXT = 2, PREV = 3, LIKE = 4, DISLIKE = 5;

    static native void action(int code);

    static native void seek(long ms);

    private static native void focusChanged(long request, int event);

    private static final int FOCUS_GRANTED = 0, FOCUS_INTERRUPTED = 1, FOCUS_LOST = 2;
    private static final String CHANNEL = "playback";
    private static final int ID = 1;
    private static final Handler main = new Handler(Looper.getMainLooper());

    private static Context app;
    private static MediaSession session;
    private static Notification notification;
    private static MediaService running;
    private static boolean starting;
    private static long requestedFocus;
    private static long handledFocus;
    private static byte[] artworkBytes;
    private static Bitmap artwork;
    private static AudioFocusRequest focus;
    private static BroadcastReceiver noisy;
    private static String tileTitle;

    static String tileTitle() {
        return tileTitle;
    }

    static void skipFromTile() {
        if (session != null && tileTitle != null) {
            action(NEXT);
        }
    }

    private static void publishTileTitle(String title) {
        if (!Objects.equals(tileTitle, title)) {
            tileTitle = title;
            NextTrackTile.refreshVisibleTile();
        }
    }

    public static void update(final Context ctx, final String title, final String artist, final byte[] cover,
            final long duration, final long position, final boolean isPlaying, final boolean liked,
            final long focusRequest) {
        main.post(new Runnable() {
            public void run() {
                show(ctx.getApplicationContext(), title, artist, cover, duration, position, isPlaying, liked,
                        focusRequest);
            }
        });
    }

    public static void hide() {
        main.post(new Runnable() {
            public void run() {
                if (running != null) {
                    running.stopForeground(STOP_FOREGROUND_REMOVE);
                    running.stopSelf();
                }
                if (app != null) {
                    app.getSystemService(NotificationManager.class).cancel(ID);
                }
                if (session != null) {
                    session.release();
                    session = null;
                }
                notification = null;
                artworkBytes = null;
                artwork = null;
                publishTileTitle(null);
                requestedFocus = 0;
                clearFocus();
            }
        });
    }

    private static void show(Context ctx, String title, String artist, byte[] cover, long duration, long position,
            boolean isPlaying, boolean liked, long focusRequest) {
        app = ctx;
        if (session == null) {
            session = new MediaSession(ctx, "yamusic-rs");
            session.setCallback(new MediaSession.Callback() {
                public void onPlay() { action(PLAY); }
                public void onPause() { action(PAUSE); }
                public void onStop() { action(PAUSE); }
                public void onSkipToNext() { action(NEXT); }
                public void onSkipToPrevious() { action(PREV); }
                public void onSeekTo(long pos) { seek(pos); }
                public void onCustomAction(String a, Bundle extras) {
                    if ("like".equals(a)) action(LIKE);
                    if ("dislike".equals(a)) action(DISLIKE);
                }
            }, main);
            Intent open = ctx.getPackageManager().getLaunchIntentForPackage(ctx.getPackageName());
            session.setSessionActivity(PendingIntent.getActivity(ctx, 0, open, PendingIntent.FLAG_IMMUTABLE));
            session.setActive(true);
        }
        if (!Arrays.equals(artworkBytes, cover)) {
            artwork = cover == null ? null : BitmapFactory.decodeByteArray(cover, 0, cover.length);
            artworkBytes = cover;
        }
        Bitmap art = artwork;
        MediaMetadata.Builder meta = new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, duration);
        if (art != null) {
            meta.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, art);
        }
        session.setMetadata(meta.build());
        session.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE
                        | PlaybackState.ACTION_SKIP_TO_NEXT | PlaybackState.ACTION_SKIP_TO_PREVIOUS
                        | PlaybackState.ACTION_SEEK_TO | PlaybackState.ACTION_STOP)
                .setState(isPlaying ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED, position,
                        isPlaying ? 1f : 0f, SystemClock.elapsedRealtime())
                .addCustomAction(new PlaybackState.CustomAction.Builder("dislike", "Не нравится",
                        R.drawable.ic_dislike).build())
                .addCustomAction(new PlaybackState.CustomAction.Builder("like", liked ? "Убрать из «Мне нравится»" : "Нравится",
                        liked ? R.drawable.ic_liked : R.drawable.ic_like).build())
                .build());

        NotificationManager nm = ctx.getSystemService(NotificationManager.class);
        if (nm.getNotificationChannel(CHANNEL) == null) {
            NotificationChannel ch = new NotificationChannel(CHANNEL, "Плеер", NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
        }
        Notification.Builder b = new Notification.Builder(ctx, CHANNEL)
                .setSmallIcon(R.drawable.ic_star)
                .setContentTitle(title)
                .setContentText(artist)
                .setLargeIcon(art)
                .setContentIntent(session.getController().getSessionActivity())
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setShowWhen(false)
                .setOngoing(isPlaying)
                .addAction(button(ctx, R.drawable.ic_prev, "Предыдущий", PREV))
                .addAction(isPlaying ? button(ctx, R.drawable.ic_pause, "Пауза", PAUSE)
                        : button(ctx, R.drawable.ic_play, "Слушать", PLAY))
                .addAction(button(ctx, R.drawable.ic_next, "Следующий", NEXT))
                .addAction(button(ctx, liked ? R.drawable.ic_liked : R.drawable.ic_like, "Нравится", LIKE))
                .setStyle(new Notification.MediaStyle()
                        .setMediaSession(session.getSessionToken())
                        .setShowActionsInCompactView(0, 1, 2));
        notification = b.build();
        publishTileTitle(title);
        requestedFocus = focusRequest;

        if (requestedFocus != 0 && running == null) {
            if (!starting && requestedFocus != handledFocus) {
                try {
                    ctx.startForegroundService(new Intent(ctx, MediaService.class));
                    starting = true;
                } catch (IllegalStateException e) {
                    Log.w("yamusic-rs", "Unable to start media playback service", e);
                    loseFocus(requestedFocus);
                }
            }
        } else if (requestedFocus != 0) {
            running.foreground();
            requestFocus();
        } else {
            if (running != null) {
                running.stopForeground(STOP_FOREGROUND_DETACH);
            }
            nm.notify(ID, notification);
            clearFocus();
        }
    }

    private static Notification.Action button(Context ctx, int icon, String title, int code) {
        Intent i = new Intent(ctx, MediaService.class).setAction(String.valueOf(code));
        PendingIntent pi = PendingIntent.getForegroundService(ctx, code, i, PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Action.Builder(android.graphics.drawable.Icon.createWithResource(ctx, icon), title, pi).build();
    }

    private static void requestFocus() {
        long request = requestedFocus;
        if (request == handledFocus) {
            return;
        }
        clearFocus();
        handledFocus = request;
        AudioManager am = app.getSystemService(AudioManager.class);
        AudioFocusRequest candidate = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build())
                .setWillPauseWhenDucked(false)
                .setOnAudioFocusChangeListener(change -> {
                    if (focus == null || request != handledFocus) {
                        return;
                    }
                    if (change == AudioManager.AUDIOFOCUS_LOSS) {
                        loseFocus(request);
                    } else if (change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) {
                        focusChanged(request, FOCUS_INTERRUPTED);
                    } else if (change == AudioManager.AUDIOFOCUS_GAIN) {
                        focusChanged(request, FOCUS_GRANTED);
                    }
                }, main)
                .build();
        if (am.requestAudioFocus(candidate) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
            Log.w("yamusic-rs", "Media audio focus denied");
            loseFocus(request);
            return;
        }
        focus = candidate;
        noisy = new BroadcastReceiver() {
            public void onReceive(Context c, Intent i) {
                if (focus == candidate) {
                    action(PAUSE);
                }
            }
        };
        app.registerReceiver(noisy, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
        focusChanged(request, FOCUS_GRANTED);
    }

    private static void loseFocus(long request) {
        handledFocus = request;
        clearFocus();
        focusChanged(request, FOCUS_LOST);
    }

    private static void clearFocus() {
        if (focus != null) {
            AudioFocusRequest old = focus;
            focus = null;
            app.getSystemService(AudioManager.class).abandonAudioFocusRequest(old);
        }
        if (noisy != null) {
            app.unregisterReceiver(noisy);
            noisy = null;
        }
    }

    private void foreground() {
        if (notification == null) {
            return;
        }
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(ID, notification);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        starting = false;
        if (notification == null) {
            stopSelf(startId);
            return START_NOT_STICKY;
        }
        running = this;
        foreground();
        String a = intent == null ? null : intent.getAction();
        if (a != null) {
            action(Integer.parseInt(a));
        }
        if (requestedFocus != 0) {
            requestFocus();
        } else {
            stopForeground(STOP_FOREGROUND_DETACH);
        }
        return START_NOT_STICKY;
    }

    @Override
    public void onTaskRemoved(Intent root) {
        android.os.Process.killProcess(android.os.Process.myPid());
    }

    @Override
    public void onDestroy() {
        if (requestedFocus != 0) {
            loseFocus(requestedFocus);
        }
        running = null;
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
