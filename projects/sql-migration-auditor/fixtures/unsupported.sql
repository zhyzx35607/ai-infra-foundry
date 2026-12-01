CREATE TRIGGER update_audit AFTER UPDATE ON accounts EXECUTE FUNCTION audit_change();
