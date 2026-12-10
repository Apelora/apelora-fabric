-- SPDX-License-Identifier: AGPL-3.0-only
-- Certificates a control plane uses or trusts, as it last read them (docs/design/certificates-and-names.md
-- §3.4): its web certificate, its Incus identities, the Incus server certificates it trusts, the
-- trust bundle's authorities and the others on Administration → System. Each control plane
-- replaces its own rows every ten minutes and after reloading its web certificate; the worker's
-- certificate alert rules read them, because the worker cannot see the control plane's files.
-- Never key material. Rows not refreshed for a day are ignored and removed by the next report.
CREATE TABLE certificate_reports (
    reporter    text NOT NULL CHECK (length(reporter) BETWEEN 1 AND 200),
    certificate text NOT NULL CHECK (length(certificate) BETWEEN 1 AND 200),
    title       text NOT NULL,
    subject     text NOT NULL,
    not_after   timestamptz NOT NULL,
    reported_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (reporter, certificate)
);
