-- Lerevar puts this in front of the server's own customScripts.lua, which runs first and as if
-- this were not there.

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

local own = find_the_servers_own()
if own then
    local out = io.stdout
    local fine, problem = xpcall(assert(loadfile(own)), function(problem)
        problem = "the server's own customScripts.lua failed: "
            .. debug.traceback(tostring(problem), 2)
        out:write("[Lerevar] " .. problem .. "\n")
        out:flush()
        return "[Lerevar] " .. problem
    end)
    if not fine then
        error(problem, 0)
    end
end

require("lerevarScripts")
