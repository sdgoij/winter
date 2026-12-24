package com.github.sdgoij.winter

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier

@Composable
fun App(
    controller: TerminalController? = null,
    errorMessage: String? = null,
    touchInputFactory: ((CellMetrics, GridDimensions) -> TerminalTouchInput?)? = null,
    onRefresh: (() -> Unit)? = null,
) {
    MaterialTheme {
        Box(modifier = Modifier.fillMaxSize()) {
            if (errorMessage != null) {
                Text(errorMessage, modifier = Modifier.fillMaxSize())
            } else {
                val terminalController = controller ?: remember { fixtureTerminalController() }
                TerminalRenderer(terminalController, Modifier.fillMaxSize(), touchInputFactory, onRefresh)
            }
        }
    }
}

private fun fixtureTerminalController(): TerminalController {
    val entries = MutableList<Color?>(267) { null }
    entries[0] = Color.Rgb(12, 12, 12)
    entries[1] = Color.Rgb(197, 15, 31)
    entries[7] = Color.Rgb(204, 204, 204)
    entries[CURSOR_COLOR_INDEX] = Color.Rgb(255, 255, 255)
    entries[SELECTION_BACKGROUND_INDEX] = Color.Rgb(40, 40, 80)

    return TerminalController(
        initialSnapshot = Snapshot(
            width = 8,
            height = 1,
            top = 0,
            document_height = 1,
            rows = listOf(
                Row(
                    document_row = 0,
                    runs = listOf(
                        Run(
                            column = 0,
                            cells = 8,
                            text = "Winter🙂",
                            graphemes = listOf(
                                GraphemeSpan(text = "Winter", column = 0, cells = 6),
                                GraphemeSpan(text = "🙂", column = 6, cells = 2),
                            ),
                            hyperlink = null,
                            attribute = Attribute(
                                foreground = Color.Index256(7),
                                background = Color.Default,
                            ),
                        ),
                    ),
                    wrapped = false,
                ),
            ),
            marks = listOf(Mark(row = 0, error = false)),
            cursor = Cursor(
                column = 7,
                row = 0,
                visible = true,
                shape = CursorShape.FullBox,
                shape_explicit = true,
                blinking = false,
            ),
            focused = true,
            selection = Selection(
                anchor = Cell(column = 0, row = 0),
                end = Cell(column = 2, row = 0),
                block = false,
            ),
            selected_text = "Win",
        ),
        initialColorTable = ColorTableDto(
            entries = entries,
            aliases = ColorAliases(
                default_foreground = 7,
                default_background = 0,
                frame_foreground = 7,
                frame_background = 0,
            ),
        ),
    )
}
