local codedeck = require("./lib/codedeck.luau")

local listing = nil
local loadedAt = 0
local byId = {}

-- The launcher asks on every keystroke; reuse the list for a few seconds.
local MAX_AGE_MS = 5000

local function withListing(cb)
  if listing and noctalia.nowMs() - loadedAt < MAX_AGE_MS then
    cb(listing)
    return
  end
  codedeck.load(function(data)
    if data then
      listing = data
      loadedAt = noctalia.nowMs()
    end
    cb(data)
  end)
end

function onQuery(text)
  local copying = false
  local needle = text
  local rest = string.match(text, "^copy%s+(.*)$")
  if rest then
    copying = true
    needle = rest
  elseif text == "copy" then
    copying = true
    needle = ""
  end

  withListing(function(data)
    local results = {}
    byId = {}
    if data then
      for index, project in ipairs(data.projects) do
        if codedeck.matches(project, needle) then
          local id = (copying and "copy:" or "open:") .. index
          byId[id] = project
          results[#results + 1] = {
            id = id,
            title = project.name,
            subtitle = codedeck.shortPath(project.path),
            glyph = copying and "copy" or "folder",
          }
        end
      end
    end
    launcher.setResults(text, results)
  end)
end

function onActivate(id)
  local project = byId[id]
  if not project then
    return
  end
  if string.sub(id, 1, 5) == "copy:" then
    codedeck.copy(project)
  else
    codedeck.open(project)
  end
end
