-- Foundation: PostGIS, the three schemas, and the per-part group roles (system spec,
-- "One database, three schemas"). Group roles are NOLOGIN; login users and their
-- passwords are created outside migrations (dev: `make db-users`).
--
-- Migrations run as the admin (superuser) role, so tables created by later migrations
-- are owned by it; the ALTER DEFAULT PRIVILEGES below (no FOR ROLE = the migrating
-- role) give each group its rights on those future objects.

-- migrate:up

CREATE EXTENSION IF NOT EXISTS postgis;

-- Roles are cluster-wide: another database in the same cluster (e.g. a parallel test
-- database) may already have created them.
DO $$
DECLARE
    r text;
BEGIN
    FOREACH r IN ARRAY ARRAY['ingest_writer', 'pipeline_writer', 'read_reader'] LOOP
        IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
            EXECUTE format('CREATE ROLE %I NOLOGIN', r);
        END IF;
    END LOOP;
END
$$;

CREATE SCHEMA ingest;
CREATE SCHEMA pipeline;
-- The pipeline owns the read schema: its read model publisher creates the versioned
-- views there (as pipeline_writer, via SET ROLE, so ownership stays with the group).
CREATE SCHEMA read AUTHORIZATION pipeline_writer;

-- Nobody but the owner may create objects in public.
REVOKE CREATE ON SCHEMA public FROM PUBLIC;

-- ingest_writer: writes the ingest schema only.
GRANT USAGE ON SCHEMA ingest TO ingest_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA ingest
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO ingest_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA ingest
    GRANT USAGE, SELECT, UPDATE ON SEQUENCES TO ingest_writer;

-- pipeline_writer: may look up ingest objects; its table-level rights there
-- (SELECT on raw_items, UPDATE of source_state.hot_until, INSERT on comment_requests)
-- are granted by the migration that creates those tables, never schema-wide.
GRANT USAGE ON SCHEMA ingest TO pipeline_writer;

-- pipeline_writer: writes the pipeline schema.
GRANT USAGE ON SCHEMA pipeline TO pipeline_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA pipeline
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO pipeline_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA pipeline
    GRANT USAGE, SELECT, UPDATE ON SEQUENCES TO pipeline_writer;

-- read_reader: SELECT on the read schema only, including future views whether they
-- are created by the publisher (pipeline_writer) or by a migration.
GRANT USAGE ON SCHEMA read TO read_reader;
ALTER DEFAULT PRIVILEGES FOR ROLE pipeline_writer IN SCHEMA read
    GRANT SELECT ON TABLES TO read_reader;
ALTER DEFAULT PRIVILEGES IN SCHEMA read
    GRANT SELECT ON TABLES TO read_reader;

-- migrate:down

ALTER DEFAULT PRIVILEGES IN SCHEMA read REVOKE SELECT ON TABLES FROM read_reader;
ALTER DEFAULT PRIVILEGES FOR ROLE pipeline_writer IN SCHEMA read
    REVOKE SELECT ON TABLES FROM read_reader;
ALTER DEFAULT PRIVILEGES IN SCHEMA pipeline
    REVOKE USAGE, SELECT, UPDATE ON SEQUENCES FROM pipeline_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA pipeline
    REVOKE SELECT, INSERT, UPDATE, DELETE ON TABLES FROM pipeline_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA ingest
    REVOKE USAGE, SELECT, UPDATE ON SEQUENCES FROM ingest_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA ingest
    REVOKE SELECT, INSERT, UPDATE, DELETE ON TABLES FROM ingest_writer;

GRANT CREATE ON SCHEMA public TO PUBLIC;

DROP SCHEMA read CASCADE;
DROP SCHEMA pipeline CASCADE;
DROP SCHEMA ingest CASCADE;
-- The group roles are kept: they are cluster-wide and other databases in the cluster
-- may still hold grants to them.
DROP EXTENSION IF EXISTS postgis;
