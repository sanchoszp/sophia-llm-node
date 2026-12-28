import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
}

android {
    namespace = "com.sanchos.sophiallmnode"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.sanchos.sophiallmnode"
        minSdk = 29
        targetSdk = 35
        versionCode = 2
        versionName = "2.0.0"

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
        debug {
            isDebuggable = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        jniLibs {
            pickFirsts += setOf(
                "**/liblitertlm_jni.so",
                "**/libLiteRt*.so",
                "**/libc++_shared.so",
            )
            excludes += setOf(
                "**/libQnnDsp*.so",
                "**/libQnnGpu.so",
            )
            useLegacyPackaging = true
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
        freeCompilerArgs.addAll("-Xskip-metadata-version-check")
    }
}

dependencies {
    implementation("com.google.ai.edge.litertlm:litertlm-android:0.21.0")
    implementation("com.google.ai.edge.litert:litert-npu-runtime-qualcomm:2.5.0")
    implementation("com.qualcomm.qti:qnn-runtime:2.53.0")
}
