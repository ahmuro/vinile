import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// The native library and its Kotlin side come from `android/tools/build-rust.sh`.
android {
    namespace = "app.vinile.proof"
    compileSdk = 35
    buildToolsVersion = "35.0.1"
    defaultConfig {
        // A name for the proof only. The real one gets registered with the signing key.
        applicationId = "app.vinile.proof"
        minSdk = 29
        targetSdk = 35
        versionCode = 1
        versionName = "proof"
        ndk { abiFilters += "arm64-v8a" }
    }
    sourceSets["main"].kotlin.srcDir("src/main/generated")
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    lint { checkReleaseBuilds = false }
}

kotlin { compilerOptions { jvmTarget = JvmTarget.JVM_17 } }

dependencies {
    implementation("androidx.media3:media3-exoplayer:1.9.2")
    implementation("androidx.media3:media3-session:1.9.2")
    implementation("net.java.dev.jna:jna:5.19.1@aar")
}
