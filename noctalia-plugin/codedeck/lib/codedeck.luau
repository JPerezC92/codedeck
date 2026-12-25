-- Shared by the widget, panel and launcher entries. Each entry loads its own
-- copy of this module, so nothing here may depend on state shared between them.
local M = {}

M.PANEL = "jperez/codedeck:projects"

-- Noctalia usually starts from the session, whose PATH may lack ~/.local/bin,
-- where install.sh puts the binary.
function M.binary()
  if noctalia.commandExists("codedeck") then
    return "codedeck"
  end
  local local_bin = noctalia.expandPath("~/.local/bin/codedeck")
  if noctalia.fileExists(local_bin) then
    return local_bin
  end
  return "codedeck"
end

-- cb(listing) on success, cb(nil, message) otherwise.
function M.load(cb)
  noctalia.runAsync({ M.binary(), "list", "--json" }, function(result)
    if result.exitCode ~= 0 then
      local detail = result.stderr
      if detail == nil or detail == "" then
        detail = "codedeck list failed (is codedeck installed?)"
      end
      cb(nil, detail)
      return
    end
    local ok, data = pcall(noctalia.json.decode, result.stdout)
    if not ok or type(data) ~= "table" or type(data.projects) ~= "table" then
      cb(nil, "codedeck returned unreadable output")
      return
    end
    cb(data)
  end)
end

-- Opening may mount a disk and wait for the polkit dialog, so allow the
-- longest time runAsync accepts.
function M.open(project)
  noctalia.osd.show("folder", "Opening " .. project.name .. "...")
  noctalia.runAsync({ M.binary(), "open", project.path }, function(result)
    if result.exitCode ~= 0 then
      local detail = result.stderr
      if detail == nil or detail == "" then
        detail = "could not open " .. project.path
      end
      noctalia.notifyError("CodeDeck", detail)
    end
  end, 60000)
end

function M.copy(project)
  if noctalia.copyToClipboard(project.path, "text/plain") then
    noctalia.osd.show("copy", "Path copied")
  else
    noctalia.notifyError("CodeDeck", "Could not copy " .. project.path)
  end
end

function M.matches(project, needle)
  if needle == nil or needle == "" then
    return true
  end
  needle = string.lower(needle)
  return string.find(string.lower(project.name), needle, 1, true) ~= nil
    or string.find(string.lower(project.path), needle, 1, true) ~= nil
end

-- ~/x for paths under the home folder, to keep rows short.
function M.shortPath(path)
  local home = noctalia.expandPath("~")
  if home ~= "" and string.sub(path, 1, #home + 1) == home .. "/" then
    return "~" .. string.sub(path, #home + 1)
  end
  return path
end

return M
