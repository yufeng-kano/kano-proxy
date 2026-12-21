-- Billing is retired: nothing reads or writes these four tables any more. Empty them, which also
-- lifts the block their user_id foreign keys (no ON DELETE) put on deleting a user. The tables
-- stay, so the previous binary still starts if this release is rolled back; a later release drops
-- them (docs/database.md).
TRUNCATE cloud_requests, cloud_checkouts, cloud_subscriptions, cloud_payment_events;
