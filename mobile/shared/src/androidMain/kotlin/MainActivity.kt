package com.github.sdgoij.winter

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.viewModels
import androidx.lifecycle.ViewModel
import winter.mobile.TerminalNativeSessionBackend
import winter.mobile.TerminalSession
import winter.mobile.TerminalSessionBackend

const val PROGRAM_EXTRA = "program"
const val COLUMNS_EXTRA = "columns"
const val ROWS_EXTRA = "rows"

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
    if (program == null || program.isBlank()) {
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

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val program = intent.getStringExtra(PROGRAM_EXTRA)
        val columns = intent.getIntExtra(COLUMNS_EXTRA, 0)
        val rows = intent.getIntExtra(ROWS_EXTRA, 0)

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
        setContent { App(controller = session.controller) }
    }
}

internal class TerminalSessionViewModel(
    private val backend: TerminalSessionBackend = TerminalNativeSessionBackend,
) : ViewModel() {
    private var session: TerminalSession? = null

    fun getOrCreateSession(program: String, columns: Int, rows: Int): TerminalSession =
        session ?: TerminalSession(program, columns, rows, backend).also { session = it }

    override fun onCleared() {
        session?.dispose()
        super.onCleared()
    }
}
