-- no-transaction
-- The relay deletes published rows older than the retention in bounded chunks, oldest first
-- (story 1.3 of #23); this partial index serves that delete without a scan of the whole outbox.
-- It is built concurrently, outside a transaction, so the writes of the outbox never wait for the
-- build (NFR-5). A build that fails leaves an invalid index: drop it and run the migration again.
CREATE INDEX CONCURRENTLY iam_outbox_published_at_idx ON iam_outbox (published_at) WHERE published_at IS NOT NULL;
