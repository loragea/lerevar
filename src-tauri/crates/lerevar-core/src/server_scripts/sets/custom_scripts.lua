-- Lerevar puts this in front of the server's own customScripts.lua, which runs first and as if
-- this were not there.
--
-- In a trial start that file may fail: it finds no network there, and folders that it can only
-- read. A line tells of it, and the scripts that are tried run all the same.

local OWN = "the server's own customScripts.lua"
local in_trial = os.getenv("LEREVAR_TRIAL") ~= nil

local function find_the_servers_own()
    for place in package.path:gmatch("[^;]+") do
        if place:sub(1, #"/lerevar/scripts/") ~= "/lerevar/scripts/" then
            local path = place:gsub("%?", "customScripts")
            local file = io.open(path)
            if file then
                file:close()
                return path
            end
        end
    end
end

local out = io.stdout
local function say(text)
    out:write("[Lerevar] " .. text .. "\n")
    out:flush()
end

local function note(problem)
    -- One about a module has its reason on lines of their own.
    problem = tostring(problem):gsub("%s*\n%s*", " ")
    problem = OWN .. " failed: " .. debug.traceback(problem, 2)
    say(problem)
    return "[Lerevar] " .. problem
end

local at_the_start = { OnServerInit = true, OnServerPostInit = true }
local register_handler = customEventHooks.registerHandler

local function register_for_a_trial(event, callback)
    if not at_the_start[event] or type(callback) ~= "function" then
        return register_handler(event, callback)
    end
    return register_handler(event, function(...)
        say("running " .. OWN .. " in " .. event)
        local arguments, count = { ... }, select("#", ...)
        local fine, status = xpcall(function()
            return callback(unpack(arguments, 1, count))
        end, note)
        say("ran " .. OWN)
        if fine then
            return status
        end
    end)
end

local own = find_the_servers_own()
if own then
    if in_trial then
        say("loading " .. OWN)
        customEventHooks.registerHandler = register_for_a_trial
    end
    local fine, problem = xpcall(function()
        assert(loadfile(own))()
    end, note)
    if customEventHooks.registerHandler == register_for_a_trial then
        customEventHooks.registerHandler = register_handler
    end
    if not fine and not in_trial then
        error(problem, 0)
    end
end

require("lerevarScripts")
