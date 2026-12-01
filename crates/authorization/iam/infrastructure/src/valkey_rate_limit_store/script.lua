-- GCRA over theoretical arrival times kept in one key per policy (Story 12.2, FR-65), for every
-- policy of a stage in one call (Story 2.4 of #23, FR-11).
--
-- KEYS[i]       rl:<policyId>:<keyHash> of the i-th policy, in the order the policies are checked
-- ARGV[2i - 1]  the emission interval of the i-th policy, in microseconds
-- ARGV[2i]      the burst tolerance of the i-th policy, in microseconds
--
-- The clock is the TIME of the server, so every gateway pod of the fleet decides on one clock.
-- The policies are decided in order, as separate calls would decide them: the first one that
-- rejects ends the call with {0, retry_after_microseconds}, and every policy before it has recorded
-- the request. Replies {1, 0} when every policy admits. A key expires when its theoretical arrival
-- time is no longer ahead of now, so an idle key is the same as no key.
local time = redis.call('TIME')
local now = tonumber(time[1]) * 1000000 + tonumber(time[2])
for index, key in ipairs(KEYS) do
  local interval = tonumber(ARGV[2 * index - 1])
  local tolerance = tonumber(ARGV[2 * index])
  local stored = tonumber(redis.call('GET', key))
  local arrival = now
  if stored and stored > now then
    arrival = stored
  end
  local ahead = arrival - now
  if ahead > tolerance then
    return {0, ahead - tolerance}
  end
  local following = arrival + interval
  local remaining_ms = math.ceil((following - now) / 1000) + 1
  redis.call('SET', key, string.format('%d', following), 'PX', string.format('%d', remaining_ms))
end
return {1, 0}
