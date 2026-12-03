-- The relay reads its epoch from a row of its own (story 1.4 of #23). It reads the epoch under a
-- share lock when it marks rows published, and the consumer of user events holds the row of
-- `iam_policy_epoch` for update for a whole batch, so the marks no longer wait for that batch.
-- `iam_policy_epoch.relay_epoch` stays the value a takeover increments, so a replica of an older
-- release fences and is fenced as before during a rolling upgrade; the trigger copies every change
-- of it into this row in the same transaction.
CREATE TABLE iam_relay_epoch (
    id SMALLINT NOT NULL,
    relay_epoch BIGINT NOT NULL,
    CONSTRAINT iam_relay_epoch_pkey PRIMARY KEY (id),
    CONSTRAINT iam_relay_epoch_id_check CHECK (id = 1),
    CONSTRAINT iam_relay_epoch_relay_epoch_check CHECK (relay_epoch >= 0)
);

INSERT INTO iam_relay_epoch (id, relay_epoch)
SELECT id, relay_epoch FROM iam_policy_epoch WHERE id = 1;

CREATE FUNCTION iam_copy_relay_epoch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE iam_relay_epoch SET relay_epoch = NEW.relay_epoch WHERE id = NEW.id;
    RETURN NEW;
END;
$$;

CREATE TRIGGER iam_policy_epoch_copy_relay_epoch
AFTER UPDATE OF relay_epoch ON iam_policy_epoch
FOR EACH ROW
WHEN (NEW.relay_epoch IS DISTINCT FROM OLD.relay_epoch)
EXECUTE FUNCTION iam_copy_relay_epoch();
