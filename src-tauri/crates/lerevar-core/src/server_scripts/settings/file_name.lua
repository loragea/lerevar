-- The name under which a script keeps its settings through DataManager is not the script's own.
-- This says it as `settings of <script>: <name>`, for whoever loads the scripts.
--
-- `running` gives the name of the script that runs now, or nil. What comes back is called after
-- each script that was loaded, since DataManager is one of them.
local function settings_names(running, say)
    local watched, said = {}, {}

    local function watch(owner, key)
        local load = type(owner) == "table" and owner[key]
        if type(load) ~= "function" or watched[load] then
            return
        end
        local function noted(name, ...)
            local script = running()
            -- A script may ask for more than one. The first is taken for its settings.
            if script and type(name) == "string" and not said[script] then
                said[script] = true
                if name:find("^[%w_%-. ]+$") then
                    say("settings of " .. script .. ": " .. name)
                end
            end
            return load(name, ...)
        end
        watched[noted] = true
        owner[key] = noted
    end

    return function()
        watch(rawget(_G, "DataManager"), "loadConfiguration")
        watch(rawget(_G, "jsonConfig"), "Load")
    end
end
