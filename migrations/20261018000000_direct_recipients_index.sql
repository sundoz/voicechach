-- Список личных диалогов ищет членство по пользователю, а не по каналу.
CREATE INDEX channel_recipients_user_id_idx ON channel_recipients (user_id);
