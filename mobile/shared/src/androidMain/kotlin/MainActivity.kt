package com.github.sdgoij.winter

import android.annotation.SuppressLint
import android.os.Bundle
import android.view.KeyEvent
import android.view.inputmethod.InputMethodManager
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.compose.setContent
import androidx.activity.viewModels
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.ViewModel
import winter.mobile.TerminalInputView
import winter.mobile.TerminalNativeSessionBackend
import winter.mobile.TerminalSession
import winter.mobile.TerminalSessionBackend

const val PROGRAM_EXTRA = "program"
const val COLUMNS_EXTRA = "columns"
const val ROWS_EXTRA = "rows"
const val DEFAULT_PROGRAM = "/system/bin/sh"
const val DEFAULT_COLUMNS = 80
const val DEFAULT_ROWS = 24

internal data class TerminalSessionRequest(
    val program: String,
    val columns: Int,
    val rows: Int,
)

internal data class TerminalIntentValidation(
    val request: TerminalSessionRequest?,
    val errorMessage: String?,
)

internal fun validateTerminalIntent(
    program: String?,
    columns: Int,
    rows: Int,
): TerminalIntentValidation {
    if (program.isNullOrBlank()) {
        return TerminalIntentValidation(
            request = null,
            errorMessage = "Missing terminal program intent extra.",
        )
    }
    if (columns <= 0 || rows <= 0) {
        return TerminalIntentValidation(
            request = null,
            errorMessage = "Missing or invalid terminal grid dimensions intent extras.",
        )
    }
    return TerminalIntentValidation(
        request = TerminalSessionRequest(program, columns, rows),
        errorMessage = null,
    )
}

class MainActivity : ComponentActivity() {
    private val sessionViewModel: TerminalSessionViewModel by viewModels()
    private var terminalSession: TerminalSession? = null
    private var terminalInputView: TerminalInputView? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val program = intent.getStringExtra(PROGRAM_EXTRA) ?: DEFAULT_PROGRAM
        val columns = intent.getIntExtra(COLUMNS_EXTRA, DEFAULT_COLUMNS)
        val rows = intent.getIntExtra(ROWS_EXTRA, DEFAULT_ROWS)

        val validation = validateTerminalIntent(program, columns, rows)
        val request = validation.request
        if (request == null) {
            setContent { App(errorMessage = validation.errorMessage) }
            return
        }

        val session = sessionViewModel.getOrCreateSession(
            request.program,
            request.columns,
            request.rows,
        )
        terminalSession = session
        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    sessionViewModel.dispose()
                    terminalSession = null
                    finish()
                }
            },
        )
        setContent {
            Box(modifier = Modifier.fillMaxSize()) {
                AndroidView(
                    factory = { context ->
                        TerminalInputView(context, session).apply {
                            setOnTouchListener { view, _ ->
                                view.performClick()
                                false
                            }
                            terminalInputView = this
                            post { requestFocus() }
                        }
                    },
                    modifier = Modifier.size(1.dp),
                    onReset = { view ->
                        terminalInputView = view
                        view.requestFocus()
                    },
                )
                App(
                    controller = session.controller,
                    touchInputFactory = { cell, grid -> terminalTouchInput(session, cell, grid) },
                    onRefresh = { session.refresh() },
                )
            }
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            terminalInputView?.post { terminalInputView?.requestFocus() }
        }
    }

    private fun terminalTouchInput(
        session: TerminalSession,
        cell: CellMetrics,
        grid: GridDimensions,
    ): TerminalTouchInput {
        val adapter = session.touchInputAdapter(cell, grid)
        return object : TerminalTouchInput {
            override fun press(x: Float, y: Float): Int {
                requestInputFocus()
                return adapter.press(x, y)
            }

            override fun drag(x: Float, y: Float): Int = adapter.drag(x, y)

            override fun release(x: Float, y: Float): Int = adapter.release(x, y)
        }
    }

    private fun requestInputFocus() {
        val view = terminalInputView ?: return
        view.requestFocus()
        val imm = getSystemService(InputMethodManager::class.java)
        imm?.showSoftInput(view, InputMethodManager.SHOW_IMPLICIT)
    }

    @SuppressLint("RestrictedApi")
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val session = terminalSession
        if (
            session != null &&
            (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP) &&
            isTerminalKey(event.keyCode, event.unicodeChar)
        ) {
            return session.dispatchKey(event)
        }
        return super.dispatchKeyEvent(event)
    }
}

internal class TerminalSessionViewModel(
    private val backend: TerminalSessionBackend = TerminalNativeSessionBackend,
) : ViewModel() {
    private var session: TerminalSession? = null

    fun getOrCreateSession(program: String, columns: Int, rows: Int): TerminalSession =
        session ?: TerminalSession(program, columns, rows, backend).also { session = it }

    fun dispose() {
        val current = session ?: return
        current.dispose()
        session = null
    }

    override fun onCleared() {
        dispose()
        super.onCleared()
    }
}
