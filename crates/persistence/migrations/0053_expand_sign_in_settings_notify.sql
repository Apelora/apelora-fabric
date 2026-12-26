-- SPDX-License-Identifier: AGPL-3.0-only
-- Every control plane process keeps the sign-in settings in memory. A change is announced on
-- `apelora_sign_in_settings` in the changing transaction, so each process reads them again when it
-- commits, and no code path that changes them can forget to say so.
CREATE FUNCTION sign_in_settings_notify() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('apelora_sign_in_settings', '');
    RETURN NULL;
END $$;
CREATE TRIGGER identity_providers_changed AFTER INSERT OR UPDATE OR DELETE ON identity_providers
    FOR EACH STATEMENT EXECUTE FUNCTION sign_in_settings_notify();
CREATE TRIGGER platform_settings_changed AFTER INSERT OR UPDATE OR DELETE ON platform_settings
    FOR EACH STATEMENT EXECUTE FUNCTION sign_in_settings_notify();
