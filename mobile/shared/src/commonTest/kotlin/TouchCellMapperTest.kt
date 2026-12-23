package com.github.sdgoij.winter

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class TouchCellMapperTest {
    private val cell = CellMetrics(width = 10f, height = 20f)
    private val grid = GridDimensions(columns = 2, rows = 2)

    @Test
    fun topLeftTouchMapsToZeroBasedCell() {
        val mapping = mapTouchToCell(x = 0f, y = 0f, cell = cell, grid = grid)

        assertEquals(Cell(column = 0, row = 0), mapping.cell)
        assertEquals(0, mapping.verticalDragSign)
    }

    @Test
    fun bottomRightTouchMapsToLastCell() {
        val mapping = mapTouchToCell(x = 19f, y = 39f, cell = cell, grid = grid)

        assertEquals(Cell(column = 1, row = 1), mapping.cell)
        assertEquals(0, mapping.verticalDragSign)
    }

    @Test
    fun wideGridTouchClampsToLastColumnAndRow() {
        val mapping = mapTouchToCell(x = 90f, y = 39f, cell = cell, grid = grid)

        assertEquals(Cell(column = 1, row = 1), mapping.cell)
        assertEquals(0, mapping.verticalDragSign)
    }

    @Test
    fun aboveGridReportsNegativeVerticalDrag() {
        val mapping = mapTouchToCell(x = 0f, y = -1f, cell = cell, grid = grid)

        assertNull(mapping.cell)
        assertEquals(-1, mapping.verticalDragSign)
    }

    @Test
    fun belowGridReportsPositiveVerticalDrag() {
        val mapping = mapTouchToCell(x = 0f, y = 40f, cell = cell, grid = grid)

        assertNull(mapping.cell)
        assertEquals(1, mapping.verticalDragSign)
    }
}
