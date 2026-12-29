plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

android {
    namespace = "io.github.dsd1001.mpxfleet"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = "io.github.dsd1001.mpxfleet"
        minSdk = flutter.minSdkVersion
        targetSdk = flutter.targetSdkVersion
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    // The core is a program of its own, so it must exist as a file.
    packaging {
        jniLibs {
            useLegacyPackaging = true
            keepDebugSymbols += "**/libmpxfleet.so"
        }
    }

    // scripts/build-android.sh names the key. Without it: the debug key.
    val key = System.getenv("MPX_KEYSTORE")
    if (key != null) {
        signingConfigs.create("release") {
            storeFile = file(key)
            storeType = "PKCS12"
            storePassword = System.getenv("MPX_KEY_PASSWORD")
            keyAlias = "mpx-fleet"
            keyPassword = storePassword
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.getByName(if (key != null) "release" else "debug")
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}
