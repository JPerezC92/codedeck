local codedeck = require("./lib/codedeck.luau")

local listing = nil
local failure = nil
local filter = ""

local function row(project)
  local subtitle = codedeck.shortPath(project.path)
  if not project.available then
    subtitle = subtitle .. "  (disk not mounted)"
  end
  return ui.row({
    key = project.path,
    gap = 6,
    align = "center",
    paddingV = 2,
  }, {
    ui.button({
      key = "open-" .. project.path,
      flexGrow = 1,
      contentAlign = "start",
      variant = "ghost",
      glyph = "folder",
      text = project.name,
      tooltip = subtitle,
      onClick = function()
        codedeck.open(project)
        panel.close()
      end,
    }),
    ui.button({
      key = "copy-" .. project.path,
      variant = "ghost",
      glyph = "copy",
      tooltip = "Copy path: " .. subtitle,
      onClick = function()
        codedeck.copy(project)
        panel.close()
      end,
    }),
  })
end

function render()
  local children = {
    ui.row({ align = "center", gap = 6 }, {
      ui.input({
        key = "filter",
        flexGrow = 1,
        placeholder = "Filter projects",
        focus = true,
        onChange = "onFilter",
      }),
      ui.button({
        glyph = "refresh",
        variant = "ghost",
        tooltip = "Refresh",
        onClick = "onRefresh",
      }),
    }),
  }

  local rows = {}
  if failure then
    rows[#rows + 1] = ui.label({ text = failure, color = "error", maxLines = 4 })
  elseif listing == nil then
    rows[#rows + 1] = ui.label({ text = "Loading..." })
  else
    for _, project in ipairs(listing.projects) do
      if codedeck.matches(project, filter) then
        rows[#rows + 1] = row(project)
      end
    end
    if #rows == 0 then
      rows[#rows + 1] = ui.label({
        text = #listing.projects == 0 and "No projects saved. Add roots in the CodeDeck window."
          or "No match.",
      })
    end
  end
  children[#children + 1] = ui.scroll({ maxHeight = 480 }, rows)

  panel.render(ui.column({ gap = 8, padding = 12 }, children))
end

function refresh()
  codedeck.load(function(data, err)
    listing = data
    failure = err
    render()
  end)
end

function onFilter(value)
  filter = value
  render()
end

function onRefresh()
  refresh()
end

function onOpen()
  filter = ""
  render()
  refresh()
end
