-- The relay deletes published rows older than the retention in bounded chunks, oldest first
-- (story 1.3 of #23); this partial index serves that delete without a scan of the whole outbox.
CREATE INDEX iam_outbox_published_at_idx ON iam_outbox (published_at) WHERE published_at IS NOT NULL;
