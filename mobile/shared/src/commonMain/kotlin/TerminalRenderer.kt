package com.github.sdgoij.winter

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size

import androidx.compose.ui.graphics.Color as ComposeColor
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.PaintingStyle
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.changedToDown
import androidx.compose.ui.input.pointer.changedToUp
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.sp

interface TerminalTouchInput {
    fun press(x: Float, y: Float): Int
    fun drag(x: Float, y: Float): Int
    fun release(x: Float, y: Float): Int
}

data class CellMetrics(
    val width: Float,
    val height: Float,
)

data class GridDimensions(
    val columns: Int,
    val rows: Int,
)

data class RunGeometry(
    val column: Int,
    val cells: Int,
    val left: Float,
    val width: Float,
)

data class SpanGeometry(
    val text: String,
    val column: Int,
    val cells: Int,
    val left: Float,
    val width: Float,
)

internal data class ImageBandGeometry(
    val left: Float,
    val top: Float,
    val width: Float,
    val height: Float,
    val sourceWidth: Int,
    val sourceHeight: Int,
)

internal data class CellRect(
    val left: Int,
    val right: Int,
)

fun deriveGrid(viewportWidth: Float, viewportHeight: Float, cell: CellMetrics): GridDimensions {
    require(cell.width > 0f && cell.height > 0f)
    return GridDimensions(
        columns = if (viewportWidth > 0f) (viewportWidth / cell.width).toInt() else 0,
        rows = if (viewportHeight > 0f) (viewportHeight / cell.height).toInt() else 0,
    )
}

fun runGeometry(run: Run, cell: CellMetrics): RunGeometry {
    require(run.cells >= 0)
    return RunGeometry(
        column = run.column,
        cells = run.cells,
        left = run.column * cell.width,
        width = run.cells * cell.width,
    )
}

fun graphemeGeometry(span: GraphemeSpan, cell: CellMetrics): SpanGeometry {
    require(span.cells >= 0)
    return SpanGeometry(
        text = span.text,
        column = span.column,
        cells = span.cells,
        left = span.column * cell.width,
        width = span.cells * cell.width,
    )
}

internal fun imageBandGeometry(
    band: ImageBand,
    rowIndex: Int,
    cell: CellMetrics,
): ImageBandGeometry {
    require(band.column_end >= band.column_begin)
    require(band.pixel_width >= 0)
    return ImageBandGeometry(
        left = band.column_begin * cell.width,
        top = rowIndex * cell.height,
        width = (band.column_end - band.column_begin) * cell.width,
        height = cell.height,
        sourceWidth = band.pixel_width,
        sourceHeight = band.cell_size.second,
    )
}

internal fun imagePixelColor(pixel: Int): ComposeColor {
    val alpha = (pixel ushr 24) and 0xff
    val red = (pixel ushr 16) and 0xff
    val green = (pixel ushr 8) and 0xff
    val blue = pixel and 0xff
    return ComposeColor(red, green, blue, alpha)
}

internal fun selectionRectForRow(
    anchor: Cell,
    end: Cell,
    block: Boolean,
    documentRow: Int,
    width: Int,
): CellRect? {
    if (width <= 0) return null
    val (start, finish) = orderedCells(anchor, end)
    if (documentRow < start.row || documentRow > finish.row) return null

    val left: Int
    val right: Int
    if (block || start.row == finish.row) {
        left = start.column.coerceAtMost(finish.column)
        right = start.column.coerceAtLeast(finish.column)
    } else {
        left = if (documentRow == start.row) start.column else 0
        right = if (documentRow == finish.row) finish.column else width - 1
    }

    val clampedLeft = left.coerceAtLeast(0)
    val clampedRight = right.coerceAtMost(width - 1)
    if (clampedLeft > clampedRight) return null
    return CellRect(clampedLeft, clampedRight)
}

@Composable
fun TerminalRenderer(
    controller: TerminalController,
    modifier: Modifier = Modifier,
    touchInputFactory: ((CellMetrics, GridDimensions) -> TerminalTouchInput?)? = null,
    onRefresh: (() -> Unit)? = null,
) {
    val refresh = onRefresh
    if (refresh != null) {
        LaunchedEffect(controller, refresh) {
            while (true) {
                withFrameNanos { refresh.invoke() }
            }
        }
    }

    val textMeasurer = rememberTextMeasurer(cacheSize = 64)
    val density = LocalDensity.current
    val layoutDirection = LocalLayoutDirection.current
    val cell = remember(textMeasurer, density, layoutDirection) {
        measureCell(density, layoutDirection, textMeasurer)
    }
    val touchModifier = touchInputFactory?.let { factory ->
        Modifier.pointerInput(cell, factory) {
            interceptOutOfBoundsChildEvents = true
            awaitPointerEventScope {
                handleTouchInput(cell, factory)
            }
        }
    } ?: Modifier

    Box(
        modifier = modifier.then(touchModifier)
            .fillMaxSize()
            .drawBehind {
                val grid = deriveGrid(size.width, size.height, cell)
                controller.resize(grid.columns, grid.rows)
                drawTerminal(controller.state.value, cell, textMeasurer)
            },
    )
}

private fun measureCell(
    density: Density,
    layoutDirection: LayoutDirection,
    textMeasurer: TextMeasurer,
): CellMetrics {
    val layout = textMeasurer.measure(
        text = "M",
        style = terminalTextStyle(ComposeColor.White),
        softWrap = false,
        constraints = Constraints(maxWidth = 1000),
        density = density,
        layoutDirection = layoutDirection,
    )
    return CellMetrics(
        width = layout.size.width.toFloat().coerceAtLeast(1f),
        height = layout.size.height.toFloat().coerceAtLeast(1f),
    )
}

private suspend fun AwaitPointerEventScope.handleTouchInput(
    cell: CellMetrics,
    factory: (CellMetrics, GridDimensions) -> TerminalTouchInput?,
) {
    var tracking = false
    while (true) {
        val event = awaitPointerEvent()
        val grid = deriveGrid(size.width.toFloat(), size.height.toFloat(), cell)
        val input = factory(cell, grid) ?: return
        for (change in event.changes) {
            val x = change.position.x
            val y = change.position.y
            when {
                change.changedToDown() -> {
                    input.press(x, y)
                    tracking = true
                }

                change.changedToUp() -> {
                    if (tracking) input.release(x, y)
                    tracking = false
                }

                change.positionChanged() && tracking -> input.drag(x, y)
            }
        }
    }
}

private fun terminalTextStyle(color: ComposeColor): TextStyle = TextStyle(
    color = color,
    fontFamily = FontFamily.Monospace,
    fontSize = 16.sp,
)

private fun DrawScope.drawTerminal(
    state: TerminalState,
    cell: CellMetrics,
    textMeasurer: TextMeasurer,
) {
    val palette = state.colorTable
    val background = resolveColor(Color.Default, palette, ColorRole.Background, ComposeColor.Black)
    fillRect(background, 0f, 0f, size.width, size.height)

    val snapshot = state.snapshot ?: return

    snapshot.rows.forEachIndexed { rowIndex, row ->
        row.runs.forEach { run ->
            val geometry = runGeometry(run, cell)
            val foreground = resolveColor(
                run.attribute.foreground,
                palette,
                ColorRole.Foreground,
                ComposeColor.White,
            )
            val runBackground = resolveColor(
                run.attribute.background,
                palette,
                ColorRole.Background,
                ComposeColor.Black,
            )
            val backgroundColor = if (run.attribute.reverse_video) foreground else runBackground
            val top = rowIndex * cell.height

            fillRect(
                backgroundColor,
                geometry.left,
                top,
                geometry.left + geometry.width,
                top + cell.height,
            )
        }
    }

    snapshot.rows.forEachIndexed { rowIndex, row ->
        row.image?.let { drawImageBand(it, rowIndex, cell) }
    }


    snapshot.rows.forEachIndexed { rowIndex, row ->
        val top = rowIndex * cell.height
        row.runs.forEach { run ->
            val geometry = runGeometry(run, cell)
            val foreground = resolveColor(
                run.attribute.foreground,
                palette,
                ColorRole.Foreground,
                ComposeColor.White,
            )
            val runBackground = resolveColor(
                run.attribute.background,
                palette,
                ColorRole.Background,
                ComposeColor.Black,
            )
            val textColor = if (run.attribute.reverse_video) runBackground else foreground

            if (!run.attribute.invisible) {
                run.graphemes.forEach { span ->
                    val spanGeometry = graphemeGeometry(span, cell)
                    if (spanGeometry.width > 0f) {
                        drawText(
                            textMeasurer = textMeasurer,
                            text = span.text,
                            topLeft = Offset(spanGeometry.left, top),
                            style = terminalTextStyle(textColor),
                            overflow = TextOverflow.Clip,
                            softWrap = false,
                            maxLines = 1,
                            size = Size(spanGeometry.width, cell.height),
                        )
                    }
                }
            }
        }
    }

    drawSelection(snapshot, palette, cell)
    drawCursor(snapshot, palette, cell)
    drawPromptMarks(snapshot, palette, cell)
}

private fun DrawScope.drawImageBand(
    band: ImageBand,
    rowIndex: Int,
    cell: CellMetrics,
) {
    val geometry = imageBandGeometry(band, rowIndex, cell)
    val targetWidth = geometry.width.toInt()
    val targetHeight = geometry.height.toInt()
    if (
        targetWidth <= 0 || targetHeight <= 0 ||
        geometry.sourceWidth <= 0 || geometry.sourceHeight <= 0
    ) return

    drawIntoCanvas { canvas ->
        for (y in 0 until targetHeight) {
            val sourceY = y * geometry.sourceHeight / targetHeight
            for (x in 0 until targetWidth) {
                val sourceX = x * geometry.sourceWidth / targetWidth
                val index = sourceY * geometry.sourceWidth + sourceX
                val pixel = band.pixels.getOrElse(index) { 0 }
                val color = imagePixelColor(pixel)
                if (color.alpha == 0f) continue
                canvas.drawRect(
                    geometry.left + x,
                    geometry.top + y,
                    geometry.left + x + 1f,
                    geometry.top + y + 1f,
                    Paint().apply {
                        this.color = ComposeColor(color.red, color.green, color.blue)
                        this.alpha = color.alpha
                    },
                )
            }
        }
    }
}

private fun DrawScope.drawSelection(
    snapshot: Snapshot,
    palette: ColorTableDto?,
    cell: CellMetrics,
) {
    val selection = snapshot.selection ?: return
    val color = resolvePaletteEntry(
        SELECTION_BACKGROUND_INDEX,
        palette,
        ColorRole.Background,
        ComposeColor(80, 80, 160),
    )

    snapshot.rows.forEachIndexed { index, row ->
        val rect = selectionRectForRow(
            selection.anchor,
            selection.end,
            selection.block,
            row.document_row,
            snapshot.width,
        )
        if (rect != null) {
            fillRect(
                color,
                rect.left * cell.width,
                index * cell.height,
                (rect.right + 1) * cell.width,
                (index + 1) * cell.height,
                alpha = 0.35f,
            )
        }
    }
}

private fun DrawScope.drawCursor(
    snapshot: Snapshot,
    palette: ColorTableDto?,
    cell: CellMetrics,
) {
    val cursor = snapshot.cursor
    if (
        !cursor.visible ||
        cursor.row < 0 || cursor.row >= snapshot.rows.size ||
        cursor.column < 0 || cursor.column >= snapshot.width
    ) return

    val color = resolvePaletteEntry(
        CURSOR_COLOR_INDEX,
        palette,
        ColorRole.Foreground,
        ComposeColor.White,
    )
    val left = cursor.column * cell.width
    val top = cursor.row * cell.height
    val right = left + cell.width
    val bottom = top + cell.height

    when (cursor.shape) {
        CursorShape.VerticalBar -> fillRect(color, left, top, left + 2f, bottom)
        CursorShape.Underscore -> fillRect(color, left, bottom - 2f, right, bottom)
        CursorShape.DoubleUnderscore -> {
            fillRect(color, left, bottom - 3f, right, bottom - 2f)
            fillRect(color, left, bottom - 1f, right, bottom)
        }

        CursorShape.EmptyBox -> strokeRect(color, left, top, right, bottom)
        CursorShape.Legacy, CursorShape.FullBox -> {
            fillRect(color, left, top, right, bottom, alpha = 0.35f)
        }
    }
}

private fun DrawScope.drawPromptMarks(
    snapshot: Snapshot,
    palette: ColorTableDto?,
    cell: CellMetrics,
) {
    snapshot.marks.forEach { mark ->
        val visibleRow = mark.row - snapshot.top
        if (visibleRow < 0 || visibleRow >= snapshot.rows.size) return@forEach

        val color = if (mark.error) {
            resolveColor(Color.Index256(1), palette, ColorRole.FrameForeground, ComposeColor.Red)
        } else {
            resolveColor(Color.Default, palette, ColorRole.FrameForeground, ComposeColor.White)
        }
        val top = visibleRow * cell.height
        fillRect(color, (size.width - 2f).coerceAtLeast(0f), top, size.width, top + cell.height)
    }
}

private fun DrawScope.fillRect(
    color: ComposeColor,
    left: Float,
    top: Float,
    right: Float,
    bottom: Float,
    alpha: Float = 1f,
) {
    if (right <= left || bottom <= top) return
    drawIntoCanvas { canvas ->
        canvas.drawRect(
            left,
            top,
            right,
            bottom,
            Paint().apply {
                this.color = color
                this.alpha = alpha
            },
        )
    }
}

private fun DrawScope.strokeRect(
    color: ComposeColor,
    left: Float,
    top: Float,
    right: Float,
    bottom: Float,
) {
    drawIntoCanvas { canvas ->
        canvas.drawRect(
            left,
            top,
            right,
            bottom,
            Paint().apply {
                this.color = color
                this.style = PaintingStyle.Stroke
                this.strokeWidth = 1f
            },
        )
    }
}

private fun orderedCells(anchor: Cell, end: Cell): Pair<Cell, Cell> {
    return if (
        anchor.row > end.row ||
        (anchor.row == end.row && anchor.column > end.column)
    ) {
        end to anchor
    } else {
        anchor to end
    }
}
