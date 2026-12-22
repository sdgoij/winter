package com.github.sdgoij.winter

import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableStateOf

data class TerminalState(
    val snapshot: Snapshot? = null,
    val colorTable: ColorTableDto? = null,
    val columns: Int = 0,
    val rows: Int = 0,
)

class TerminalController(
    initialSnapshot: Snapshot? = null,
    initialColorTable: ColorTableDto? = null,
) {
    val state: MutableState<TerminalState> = mutableStateOf(
        TerminalState(snapshot = initialSnapshot, colorTable = initialColorTable),
    )

    var onResize: ((columns: Int, rows: Int) -> Unit)? = null

    fun updateSnapshot(snapshot: Snapshot) {
        state.value = state.value.copy(snapshot = snapshot)
    }

    fun updateColorTable(colorTable: ColorTableDto) {
        state.value = state.value.copy(colorTable = colorTable)
    }

    fun resize(columns: Int, rows: Int) {
        if (columns <= 0 || rows <= 0) return
        if (state.value.columns == columns && state.value.rows == rows) return

        state.value = state.value.copy(columns = columns, rows = rows)
        onResize?.invoke(columns, rows)
    }
}
