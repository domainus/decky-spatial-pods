-- Thin Millennium v3 Lua backend bridging SpatialPods' frontend to the local
-- spatialpods-millennium loopback bridge (running the shared Decky main.Plugin).

local fs = require("fs")
local http = require("http")
local json = require("json")
local logger = require("logger")
local millennium = require("millennium")
local utils = require("utils")

local cached_info = nil

local function daemon_info_path()
    local override = utils.getenv("SPATIALPODS_DAEMON_INFO")
    if override and override ~= "" then
        return override
    end
    local home = utils.getenv("HOME") or ""
    return fs.join(home, ".local", "share", "spatial-pods", "daemon.json")
end

local function load_daemon_info(force_refresh)
    if cached_info and not force_refresh then
        return cached_info, nil
    end

    local path = daemon_info_path()
    if not fs.exists(path) then
        cached_info = nil
        return nil, "SpatialPods Millennium bridge is not running (missing " .. path .. ")"
    end

    local raw = utils.read_file(path)
    if not raw or raw == "" then
        cached_info = nil
        return nil, "Failed to read " .. path
    end

    local ok, parsed = pcall(json.decode, raw)
    if not ok or type(parsed) ~= "table" or not parsed.url or not parsed.token then
        cached_info = nil
        return nil, "Invalid daemon.json at " .. path
    end

    cached_info = parsed
    return parsed, nil
end

local function forward_post(endpoint, payload_json, timeout_secs)
    local info, err = load_daemon_info(false)
    if not info then
        return json.encode({ ok = false, error = err })
    end

    local body = type(payload_json) == "string" and payload_json or "{}"
    local opts = {
        headers = {
            ["Content-Type"] = "application/json",
            ["X-SpatialPods-Token"] = info.token,
        },
        timeout = timeout_secs or 15,
    }

    local resp, req_err = http.post(info.url .. endpoint, body, opts)

    -- Retry once after refreshing daemon.json in case the service restarted on a new port.
    if not resp or resp.status == 0 or resp.status == 401 then
        local refreshed, refresh_err = load_daemon_info(true)
        if not refreshed then
            local msg = refresh_err or req_err or "SpatialPods bridge unreachable"
            return json.encode({ ok = false, error = msg })
        end
        opts.headers["X-SpatialPods-Token"] = refreshed.token
        resp, req_err = http.post(refreshed.url .. endpoint, body, opts)
    end

    if not resp then
        return json.encode({
            ok = false,
            error = "SpatialPods bridge request failed: " .. tostring(req_err),
        })
    end

    if type(resp.body) == "string" and resp.body ~= "" then
        return resp.body
    end

    return json.encode({
        ok = false,
        error = "Empty response from SpatialPods bridge (HTTP " .. tostring(resp.status) .. ")",
    })
end

function get_daemon_info()
    local info, err = load_daemon_info(true)
    if not info then
        return json.encode({ ok = false, error = err })
    end
    return json.encode({
        ok = true,
        url = info.url,
        token = info.token,
        pid = info.pid,
        version = info.version,
    })
end

function rpc_call(payload_json)
    return forward_post("/rpc", payload_json, 20)
end

function health_check()
    local info, err = load_daemon_info(true)
    if not info then
        return json.encode({ ok = false, error = err })
    end
    local resp, req_err = http.get(info.url .. "/health", { timeout = 5 })
    if not resp then
        return json.encode({ ok = false, error = tostring(req_err) })
    end
    return resp.body or json.encode({ ok = resp.status == 200 })
end

local function on_load()
    logger:info("SpatialPods Millennium bridge loaded (Millennium " .. tostring(millennium.version()) .. ")")
    local info, err = load_daemon_info(true)
    if info then
        logger:info("SpatialPods bridge discovered at " .. tostring(info.url))
    else
        logger:warn("SpatialPods bridge not yet reachable: " .. tostring(err))
    end
    millennium.ready()
end

local function on_frontend_loaded()
    logger:info("SpatialPods Millennium frontend initialized")
end

local function on_unload()
    cached_info = nil
    logger:info("SpatialPods Millennium bridge unloaded")
end

return {
    on_load = on_load,
    on_frontend_loaded = on_frontend_loaded,
    on_unload = on_unload,
    get_daemon_info = get_daemon_info,
    rpc_call = rpc_call,
    health_check = health_check,
}
