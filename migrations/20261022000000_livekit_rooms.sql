-- A deleted room name must never be issued to a new generation of callers.
ALTER TABLE channels ADD COLUMN livekit_room uuid;
