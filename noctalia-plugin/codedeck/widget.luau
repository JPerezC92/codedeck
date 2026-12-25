local codedeck = require("./lib/codedeck.luau")

barWidget.setGlyph("folder")
barWidget.setTooltip("CodeDeck projects")

function onClick()
  noctalia.togglePanel(codedeck.PANEL)
end
