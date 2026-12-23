package com.github.sdgoij.winter

data class TouchCellMapping(
    val cell: Cell?,
    val verticalDragSign: Int,
)

fun mapTouchToCell(
    x: Float,
    y: Float,
    cell: CellMetrics,
    grid: GridDimensions,
): TouchCellMapping {
    require(cell.width > 0f && cell.height > 0f)
    require(grid.columns > 0 && grid.rows > 0)

    val gridHeight = grid.rows * cell.height
    val verticalDragSign = when {
        y < 0f -> -1
        y >= gridHeight -> 1
        else -> 0
    }
    if (verticalDragSign != 0) {
        return TouchCellMapping(cell = null, verticalDragSign = verticalDragSign)
    }

    val column = (x / cell.width).toInt().coerceIn(0, grid.columns - 1)
    val row = (y / cell.height).toInt().coerceIn(0, grid.rows - 1)
    return TouchCellMapping(
        cell = Cell(column = column, row = row),
        verticalDragSign = 0,
    )
}
