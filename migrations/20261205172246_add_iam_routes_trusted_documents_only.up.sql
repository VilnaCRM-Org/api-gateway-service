-- The flag `trusted_documents_only` of a route (ADR 0034, FR-24): the federated route accepts only
-- registered trusted documents and refuses an inline document. Every existing route accepts inline
-- documents.
ALTER TABLE iam_routes ADD COLUMN trusted_documents_only BOOLEAN NOT NULL DEFAULT false;
