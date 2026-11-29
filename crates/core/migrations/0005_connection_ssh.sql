-- The SSH bastion a connection goes through, as JSON (host, port, user, how to log in), or NULL
-- for a direct connection. Its password or key passphrase is in the system keychain under
-- "ssh:<id>", never here.
ALTER TABLE connections ADD COLUMN ssh TEXT;
