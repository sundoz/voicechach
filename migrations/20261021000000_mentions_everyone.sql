-- Снимок на момент отправки: право могли забрать позже, а упоминание остаётся.
ALTER TABLE messages
    ADD COLUMN mentions_everyone BOOLEAN NOT NULL DEFAULT false;
