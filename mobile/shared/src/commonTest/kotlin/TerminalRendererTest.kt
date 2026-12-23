package com.github.sdgoij.winter

import androidx.compose.ui.graphics.Color as ComposeColor
import kotlin.test.Test
import kotlin.test.assertEquals

class TerminalRendererTest {
    @Test
    fun gridMetricsUseTheMeasuredMonospaceCell() {
        val cell = CellMetrics(width = 10f, height = 20f)

        assertEquals(GridDimensions(columns = 8, rows = 3), deriveGrid(80f, 60f, cell))
        assertEquals(GridDimensions(columns = 0, rows = 0), deriveGrid(0f, 0f, cell))
    }

    @Test
    fun graphemeMetricsKeepCjkEmojiAndCombiningCellWidths() {
        val cell = CellMetrics(width = 10f, height = 20f)
        val spans = listOf(
            GraphemeSpan(text = "中", column = 0, cells = 2),
            GraphemeSpan(text = "🙂", column = 2, cells = 2),
            GraphemeSpan(text = "é", column = 4, cells = 2),
        )

        val geometries = spans.map { graphemeGeometry(it, cell) }
        assertEquals(listOf(0f, 20f, 40f), geometries.map { it.left })
        assertEquals(listOf(20f, 20f, 20f), geometries.map { it.width })
        assertEquals("é", geometries[2].text)

        val run = Run(column = 2, cells = 4, text = "test")
        assertEquals(RunGeometry(column = 2, cells = 4, left = 20f, width = 40f), runGeometry(run, cell))
    }

    @Test
    fun selectionProjectionUsesDocumentRowsAndBlockColumns() {
        assertEquals(
            CellRect(left = 0, right = 7),
            selectionRectForRow(
                anchor = Cell(column = 2, row = 1),
                end = Cell(column = 1, row = 3),
                block = false,
                documentRow = 2,
                width = 8,
            ),
        )
        assertEquals(
            CellRect(left = 1, right = 3),
            selectionRectForRow(
                anchor = Cell(column = 1, row = 1),
                end = Cell(column = 3, row = 3),
                block = true,
                documentRow = 2,
                width = 8,
            ),
        )
    }

    @Test
    fun resizeNotifiesOnlyWhenGridDimensionsChange() {
        val controller = TerminalController()
        val resizes = mutableListOf<Pair<Int, Int>>()
        controller.onResize = { columns, rows -> resizes += columns to rows }

        controller.resize(8, 2)
        controller.resize(8, 2)
        controller.resize(9, 2)

        assertEquals(listOf(8 to 2, 9 to 2), resizes)
    }

    @Test
    fun paletteResolutionUsesTheCurrentEntries() {
        val initial = ColorTableDto(
            entries = listOf(Color.Rgb(1, 2, 3), Color.Rgb(0, 0, 0)),
            aliases = ColorAliases(default_foreground = 0, default_background = 1),
        )
        assertEquals(
            ComposeColor(1, 2, 3),
            resolveColor(Color.Default, initial, ColorRole.Foreground, ComposeColor.White),
        )

        val updated = initial.copy(
            entries = listOf(Color.Rgb(9, 8, 7), Color.Rgb(0, 0, 0)),
        )
        assertEquals(
            ComposeColor(9, 8, 7),
            resolveColor(Color.Default, updated, ColorRole.Foreground, ComposeColor.White),
        )
    }

    @Test
    fun imageBandGeometryScalesSourcePixelsIntoMeasuredCells() {
        val band = ImageBand(
            cell_size = 2 to 1,
            column_begin = 1,
            column_end = 3,
            pixel_width = 4,
            pixels = listOf(-1, 0, 255, 16711680),
            revision = 1L,
        )

        assertEquals(
            ImageBandGeometry(
                left = 10f,
                top = 40f,
                width = 20f,
                height = 20f,
                sourceWidth = 4,
                sourceHeight = 1,
            ),
            imageBandGeometry(band, rowIndex = 2, cell = CellMetrics(width = 10f, height = 20f)),
        )
    }

    @Test
    fun imagePixelsPreservePackedArgbChannels() {
        assertEquals(
            ComposeColor(255, 255, 255, 255),
            imagePixelColor(0xFFFFFFFF.toInt()),
        )
        assertEquals(
            ComposeColor(255, 255, 255, 128),
            imagePixelColor(0x80FFFFFF.toInt()),
        )
        assertEquals(
            ComposeColor(0, 255, 0, 255),
            imagePixelColor(0xFF00FF00.toInt()),
        )
    }
}
