-- Картинка профиля. Ключ в бакете и тип хранятся вместе или никак.
ALTER TABLE users
    ADD COLUMN avatar_key TEXT,
    ADD COLUMN avatar_type TEXT,
    ADD CONSTRAINT users_avatar_pair CHECK (
        (avatar_key IS NULL AND avatar_type IS NULL)
        OR (avatar_key IS NOT NULL AND avatar_type IS NOT NULL)
    );
