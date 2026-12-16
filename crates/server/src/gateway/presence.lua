-- One deadline per socket. Only the first join and the last departure publish.
local leases, counts, names, events = unpack(KEYS)
local action, user, socket, username, ttl = unpack(ARGV)
local now = tonumber(redis.call('TIME')[1])

local function publish(id, name, status)
  redis.call('PUBLISH', events, cjson.encode({
    event = 'PRESENCE_UPDATE',
    data = {user_id = id, username = name, status = status}
  }))
end

local function remove(member)
  if redis.call('ZREM', leases, member) == 0 then return end
  local id = string.match(member, '^([^:]+):')
  if redis.call('HINCRBY', counts, id, -1) == 0 then
    local name = redis.call('HGET', names, id)
    redis.call('HDEL', counts, id)
    redis.call('HDEL', names, id)
    publish(id, name, 'offline')
  end
end

if action == 'sweep' then
  local expired = redis.call('ZRANGEBYSCORE', leases, '-inf', now, 'LIMIT', 0, 256)
  for _, member in ipairs(expired) do remove(member) end
  return #expired
end

local member = user .. ':' .. socket
if action == 'leave' then
  remove(member)
elseif redis.call('ZADD', leases, now + tonumber(ttl), member) == 1 then
  if redis.call('HINCRBY', counts, user, 1) == 1 then
    redis.call('HSET', names, user, username)
    publish(user, username, 'online')
  end
end
return 0
