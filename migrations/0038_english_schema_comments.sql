-- The two objects whose comments were written in Spanish before the repository
-- standardised on English. Their original files stay untouched: `sqlx::migrate!`
-- validates a checksum per applied migration, so editing an applied file makes
-- every deployed database fail at startup. Comments are metadata, so they can
-- be restated here without touching a column.

COMMENT ON COLUMN sessions.token_hash IS
    'SHA-256 of the token handed to the client. The clear token exists only in the cookie, so a leak of this column cannot authenticate.';

COMMENT ON COLUMN sessions.user_agent IS
    'Captured to detect cookie theft: the session counts as compromised when it changes. Truncated to 512 characters at capture.';

COMMENT ON TYPE movement_reason IS
    'Why stock moved, and in which direction: purchase and return add; sale, purchase_return and loss subtract; adjustment is either direction, for correcting an inventory count.';
