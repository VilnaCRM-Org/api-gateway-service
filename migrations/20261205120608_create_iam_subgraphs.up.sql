-- The services registered as Federation v2 subgraphs (ADR 0034): the routing URL the federation
-- router calls for each. A service joins the supergraph when it holds a registration and an
-- active Federation v2 SDL; routing URLs are deployment data and never come from the SDL.
CREATE TABLE iam_subgraphs (
    service TEXT NOT NULL,
    routing_url TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT iam_subgraphs_pkey PRIMARY KEY (service),
    CONSTRAINT iam_subgraphs_service_check CHECK (
        char_length(service) <= 63 AND service ~ '^[a-z][a-z0-9]*(-[a-z0-9]+)*$'
    ),
    CONSTRAINT iam_subgraphs_routing_url_check CHECK (
        octet_length(routing_url) <= 2048 AND routing_url ~ '^https?://[^/?#@]+([/?][^#]*)?$'
    ),
    CONSTRAINT iam_subgraphs_updated_at_check CHECK (updated_at >= created_at)
);
