ALTER TABLE iam_subgraphs
    DROP CONSTRAINT iam_subgraphs_path_check,
    DROP CONSTRAINT iam_subgraphs_binding_check,
    DROP CONSTRAINT iam_subgraphs_upstream_id_fkey,
    DROP COLUMN path,
    DROP COLUMN upstream_id;
