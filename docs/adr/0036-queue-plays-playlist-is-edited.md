# 0036. Play from the queue only, and keep the playlist for editing

Date: 2026-12-24

## Status

Accepted

## Context

[ADR-0012](0012-up-next-queue.md) kept the playlist as what plays, with a separate up-next queue in
front of it. Once playlists could be saved ([ADR-0027](0027-saved-playlists-in-toml-with-library-roots.md)),
the playlist had two jobs: what's playing, and the list being put together. Double-clicking a track in
the Media Library replaces what's playing with its folder, so it also threw away a half-made playlist.
Using the app that way was reported as "messing it up": you can't listen to things while deciding what
goes in.

The request was that the playlist and the queue be separate concepts, and that songs can be dragged
into an open playlist.

## Decision

- **The queue is the only thing that plays** (`src/queue.rs`): one ordered list with the current
  track, moved through with shuffle and repeat. Playing a folder, album, search result or playlist
  fills it. **Add to queue** adds at the end. **Play next** goes right after the current track, and
  those play in order before anything else, even with shuffle on.
- **The playlist is only for editing** (`src/playlist.rs`). It changes when tracks are added, removed
  or reordered, or another playlist is opened. Playing it copies its tracks into the queue.
- **The Playlist window has two tabs**, Queue and Playlist. Both are drawn by `src/track_list.rs`.
- **Tracks and album headers can be dragged** from the Media Library to a place in either list.
  Dragging over a tab opens it.
- **Classic skins show the queue** in their playlist window, as Winamp's list was what's playing. The
  playlist gets a Playlist Editor window beside it.
- **Saved playlists** in the sidebar open for editing on a click. Playing one from its menu leaves the
  playlist being edited alone.
- **The session** keeps both lists, with `version = 2`. In an older session the playlist becomes both
  the queue (with its up-next tracks in place) and the playlist.

This replaces ADR-0012.

## Consequences

- Listening never changes the playlist you're putting together.
- Playing something new replaces the queue, tracks added with Add to queue included. Under ADR-0012
  those were kept.
- Add to queue after playing a folder comes after the rest of the folder; Play next is the way to hear
  something sooner.
- Edits to a playlist that's playing don't reach the queue until it's played again.
- Opening a playlist, or New, still replaces the one being edited without asking.
- Folders in the tree and folder rows can't be dragged, as their tracks aren't known without reading
  them.
