plugins {
    alias(libs.plugins.android.application)
}

// The application module owns identity, the manifest, native libraries and R8.
// Kotlin and Compose stay in :shared.
android {
    namespace = "com.github.sdgoij.winter"
    compileSdk = 37

    defaultConfig {
        applicationId = "com.github.sdgoij.winter"
        minSdk = 26
        targetSdk = 33
        versionCode = 1
        versionName = "0.1.0"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "x86_64")
            isUniversalApk = false
        }
    }

    lint {
        // Android 13 (API 33) is the required target; targeting newer levels
        // opts into behavior changes this host has not been validated against.
        disable += "OldTargetApi"
    }
}

dependencies {
    implementation(project(":shared"))

}
