package io.github.spolzermod.yamusicrs;

import android.os.Build;
import android.service.quicksettings.Tile;
import android.service.quicksettings.TileService;

public final class NextTrackTile extends TileService {
    private static NextTrackTile listening;

    static void refreshVisibleTile() {
        if (listening != null) {
            listening.refreshTile();
        }
    }

    @Override public void onStartListening() {
        super.onStartListening();
        listening = this;
        refreshTile();
    }

    @Override public void onStopListening() {
        if (listening == this) listening = null;
        super.onStopListening();
    }

    @Override public void onDestroy() {
        if (listening == this) listening = null;
        super.onDestroy();
    }

    @Override public void onClick() {
        if (isLocked()) {
            unlockAndRun(MediaService::skipFromTile);
        } else {
            MediaService.skipFromTile();
        }
    }

    private void refreshTile() {
        Tile tile = getQsTile();
        if (tile == null) return;
        String title = MediaService.tileTitle();
        tile.setLabel(getString(R.string.next_track_tile));
        tile.setState(title == null ? Tile.STATE_UNAVAILABLE : Tile.STATE_ACTIVE);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.setSubtitle(isLocked() ? null : title);
        }
        tile.updateTile();
    }
}
