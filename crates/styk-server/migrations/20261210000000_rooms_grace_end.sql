-- The grace period after channels became rooms ends
-- (knowledge/foundations/rooms-rename.md). Old names are no longer accepted,
-- so MCP Events subscriptions stored under them move to the room names, and
-- webhooks no longer keep an old payload shape.

UPDATE event_subscriptions SET name = 'room.message' WHERE name = 'channel.message';
UPDATE event_subscriptions SET name = 'room.changed' WHERE name = 'channel.changed';
UPDATE event_subscriptions SET name = 'room.files' WHERE name = 'channel.files';
UPDATE event_subscriptions SET arguments = replace(arguments, '"channels":', '"rooms":');

ALTER TABLE webhooks DROP COLUMN legacy;
