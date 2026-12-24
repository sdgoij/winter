import java.io.File
import org.gradle.api.tasks.Exec
import org.gradle.api.tasks.TaskProvider

plugins {
    alias(libs.plugins.android.application) apply false
    alias(libs.plugins.android.kotlin.multiplatform.library) apply false
    alias(libs.plugins.kotlin.multiplatform) apply false
    alias(libs.plugins.compose.multiplatform) apply false
    alias(libs.plugins.compose.compiler) apply false
}

// Native libraries are packaging inputs, not terminal logic. Without -Pnative,
// Gradle uses the libraries already in androidApp/src/main/jniLibs.
val repoRoot: File = rootProject.projectDir.parentFile

val cargoNdk: TaskProvider<Exec> = tasks.register<Exec>("cargoNdk") {
    description = "Build the Android native libraries with cargo-ndk."
    workingDir = repoRoot
    commandLine(
        listOf("cargo", "ndk") + listOf(
            "--platform", "26",
            "-t", "arm64-v8a", "-t", "x86_64",
            "-o", "mobile/androidApp/src/main/jniLibs",
            "build", "--release", "-p", "winter-mobile",
            "--features", "android-pty",
        ),
    )
}

val stripNdk: TaskProvider<Exec> = tasks.register<Exec>("stripNdk") {
    description = "Strip the Android native libraries produced by cargoNdk."
    dependsOn(cargoNdk)
    workingDir = repoRoot
    commandLine("sh", "mobile/scripts/strip-android.sh")
}

if (providers.gradleProperty("native").isPresent) {
    project(":androidApp").tasks.matching {
        it.name.startsWith("merge") && it.name.endsWith("JniLibFolders")
    }.configureEach {
        dependsOn(stripNdk)
    }
}
