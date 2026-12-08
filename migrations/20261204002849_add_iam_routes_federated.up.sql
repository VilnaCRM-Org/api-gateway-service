-- The flag `federated` of a route (ADR 0034, FR-16): the route is the federated GraphQL endpoint of
-- the reserved catalogue service `federation`, authorized against the supergraph. Every existing
-- route is not federated.
ALTER TABLE iam_routes ADD COLUMN federated BOOLEAN NOT NULL DEFAULT false;
