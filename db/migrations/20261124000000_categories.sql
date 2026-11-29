-- Groups and categories (docs/specs/categories.md; implementation plan slice K.1).
-- The 8 category ids of before the groups become news categories (`traffic` →
-- `news/traffic`) everywhere a category is stored: understandings, understand examples
-- (people's and the LLM's answers), understand rules' output templates, rule audits, the
-- review queue's understand suggestions and answers, and stories (so the read views).
-- The LLM's raw responses (llm_calls, batch_requests) stay as they were answered: the
-- pipeline reads an old id in an answer as its news category.
-- categories: the list in force, as the publisher wrote it (config/categories.yaml:
--   the categories of published groups, in the file's order), with the hash of that list;
--   read.categories_v1 shows it to the server.

-- migrate:up

CREATE FUNCTION pipeline.k1_news_id(category text) RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN category IN ('incident', 'traffic', 'utilities', 'notice', 'weather',
                                  'infrastructure', 'community', 'other')
                THEN 'news/' || category ELSE category END
$$;
-- A JSON answer (or rule template) with its category mapped; anything else as it is.
CREATE FUNCTION pipeline.k1_news_answer(answer jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN jsonb_typeof(answer) = 'object' AND jsonb_typeof(answer->'category') = 'string'
                THEN jsonb_set(answer, '{category}', to_jsonb(pipeline.k1_news_id(answer->>'category')))
                ELSE answer END
$$;

UPDATE pipeline.understandings SET category = pipeline.k1_news_id(category)
 WHERE category <> pipeline.k1_news_id(category);
UPDATE pipeline.stories SET category = pipeline.k1_news_id(category)
 WHERE category <> pipeline.k1_news_id(category);
UPDATE pipeline.examples SET output = pipeline.k1_news_answer(output)
 WHERE task = 'understand' AND output <> pipeline.k1_news_answer(output);
UPDATE pipeline.rules SET output = pipeline.k1_news_answer(output)
 WHERE task = 'understand' AND output <> pipeline.k1_news_answer(output);
UPDATE pipeline.rule_audits SET rule_output = pipeline.k1_news_answer(rule_output),
                                fallback_output = pipeline.k1_news_answer(fallback_output)
 WHERE rule_output <> pipeline.k1_news_answer(rule_output)
    OR fallback_output <> pipeline.k1_news_answer(fallback_output);
UPDATE pipeline.review_queue SET suggestion = pipeline.k1_news_answer(suggestion),
                                 answer = pipeline.k1_news_answer(answer)
 WHERE task = 'understand'
   AND (suggestion IS DISTINCT FROM pipeline.k1_news_answer(suggestion)
        OR answer IS DISTINCT FROM pipeline.k1_news_answer(answer));

DROP FUNCTION pipeline.k1_news_answer(jsonb);
DROP FUNCTION pipeline.k1_news_id(text);

CREATE TABLE pipeline.categories (
    id               text PRIMARY KEY CHECK (id ~ '^[a-z_]+/[a-z][a-z0-9_]*$'),
    category_group   text NOT NULL CHECK (category_group IN ('news', 'whats_on', 'classified')),
    label_vi         text NOT NULL,
    label_en         text NOT NULL,
    colour           text NOT NULL CHECK (colour ~ '^#[0-9a-f]{6}$'),
    shown_by_default boolean NOT NULL,
    -- the order of config/categories.yaml (chips and legends follow it)
    position         integer NOT NULL,
    -- the hash of the list it was published from (the understand stage version's)
    list_hash        text NOT NULL,
    published_at     timestamptz NOT NULL,
    CHECK (split_part(id, '/', 1) = category_group)
);

CREATE VIEW read.categories_v1 AS
SELECT id, category_group AS "group", label_vi, label_en, colour, shown_by_default, position
  FROM pipeline.categories;

-- migrate:down

DROP VIEW read.categories_v1;
DROP TABLE pipeline.categories;

CREATE FUNCTION pipeline.k1_bare_id(category text) RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN category IN ('news/incident', 'news/traffic', 'news/utilities', 'news/notice',
                                  'news/weather', 'news/infrastructure', 'news/community', 'news/other')
                THEN substr(category, 6) ELSE category END
$$;
CREATE FUNCTION pipeline.k1_bare_answer(answer jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN jsonb_typeof(answer) = 'object' AND jsonb_typeof(answer->'category') = 'string'
                THEN jsonb_set(answer, '{category}', to_jsonb(pipeline.k1_bare_id(answer->>'category')))
                ELSE answer END
$$;

UPDATE pipeline.understandings SET category = pipeline.k1_bare_id(category);
UPDATE pipeline.stories SET category = pipeline.k1_bare_id(category);
UPDATE pipeline.examples SET output = pipeline.k1_bare_answer(output) WHERE task = 'understand';
UPDATE pipeline.rules SET output = pipeline.k1_bare_answer(output) WHERE task = 'understand';
UPDATE pipeline.rule_audits SET rule_output = pipeline.k1_bare_answer(rule_output),
                                fallback_output = pipeline.k1_bare_answer(fallback_output);
UPDATE pipeline.review_queue SET suggestion = pipeline.k1_bare_answer(suggestion),
                                 answer = pipeline.k1_bare_answer(answer)
 WHERE task = 'understand';

DROP FUNCTION pipeline.k1_bare_answer(jsonb);
DROP FUNCTION pipeline.k1_bare_id(text);
