-- An API token can hold one of four built-in roles, with exactly that role's permissions. It is
-- stored as `builtin:<key>`, apart from the legacy roles (`auditor` is both a legacy name and a
-- built-in key), and so that an earlier release refuses it as an unknown role instead of reading
-- it as the wider legacy role of the same family. Existing rows keep their legacy role.
ALTER TABLE api_tokens DROP CONSTRAINT api_tokens_role_check;
ALTER TABLE api_tokens ADD CONSTRAINT api_tokens_role_check CHECK (role IN (
    'fabric-admin', 'operator', 'studio-designer', 'auditor',
    'builtin:fabric-administrator', 'builtin:application-operator',
    'builtin:application-designer', 'builtin:auditor'
));
