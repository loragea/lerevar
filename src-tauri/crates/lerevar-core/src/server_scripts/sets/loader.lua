
-- What a script registers is run as that script, so that an error names it. TES3MP ends at
-- any error, and one in a function of its own would name nobody.
local running = nil

-- Past `print` and TES3MP's log, which a script can replace and an owner can turn down. A
-- line is written at once, or it would be lost when the game ends with an error.
local out = io.stdout
local function say(text)
    out:write("[Lerevar] " .. text .. "\n")
    out:flush()
end

local function run_as(name, what, ...)
    local arguments, count = { ... }, select("#", ...)
    local before = running
    running = name
    local results = { xpcall(function()
        return what(unpack(arguments, 1, count))
    end, function(problem)
        problem = tostring(problem)
        if problem:sub(1, 17) == "[Lerevar] script " then
            return problem
        end
        -- One about a module has its reason on lines of their own.
        problem = problem:gsub("%s*\n%s*", " ")
        local failed = "script " .. name .. " failed: " .. debug.traceback(problem, 2)
        say(failed)
        return "[Lerevar] " .. failed
    end) }
    running = before
    if not results[1] then
        error(results[2], 0)
    end
    return unpack(results, 2, table.maxn(results))
end

local at_the_start = { OnServerInit = true, OnServerPostInit = true }

local function of_the_running_script(event, callback)
    local name = running
    if name == nil or type(callback) ~= "function" then
        return callback
    end
    return function(...)
        if at_the_start[event] then
            say("running " .. name .. " in " .. event)
        end
        return run_as(name, callback, ...)
    end
end

local register_handler = customEventHooks.registerHandler
function customEventHooks.registerHandler(event, callback)
    return register_handler(event, of_the_running_script(event, callback))
end

local register_validator = customEventHooks.registerValidator
function customEventHooks.registerValidator(event, callback)
    return register_validator(event, of_the_running_script(event, callback))
end

local register_command = customCommandHooks.registerCommand
function customCommandHooks.registerCommand(command, callback)
    return register_command(command, of_the_running_script(nil, callback))
end

for name, value in pairs(switches) do
    config[name] = value
end

local note_settings_names = settings_names(function() return running end, say)

for _, script in ipairs(scripts) do
    say("loading " .. script.name)
    local loaded = run_as(script.name, require, script.module)
    -- To Lua these are two modules, and a script that others ask for by both names would run
    -- twice.
    package.loaded[script.also] = loaded
    if script.global then
        _G[script.global] = loaded
    end
    note_settings_names()
end
say("all scripts loaded")

-- The last of these handlers.
register_handler("OnServerPostInit", function()
    say("all scripts started")
end)
