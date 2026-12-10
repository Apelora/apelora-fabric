-- Deploying an application into a registered sector (ADR 0018).
--
-- An application lives in one sector, chosen at its first deployment; NULL is the home sector
-- (the Incus cluster the control plane runs against), so every existing application stays there.
-- A sector cannot be forgotten while an application is recorded in it.
ALTER TABLE applications ADD COLUMN sector text REFERENCES sectors (name) ON DELETE RESTRICT;

-- A job's sector, copied from its application when it is queued; NULL is the home sector. Kept
-- without a reference so a job's history survives the sector being forgotten.
ALTER TABLE jobs ADD COLUMN sector text;

-- The Incus projects (environments) a sector admits, kept by infrastructure administrators. A
-- newly registered sector admits none.
ALTER TABLE sectors ADD COLUMN projects text[] NOT NULL DEFAULT '{}';
