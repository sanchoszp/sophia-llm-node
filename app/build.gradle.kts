import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("com.chaquo.python")
}

android {
    namespace = "com.sanchos.sophiallmnode"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.sanchos.sophiallmnode"
        minSdk = 29
        targetSdk = 35
        versionCode = 100
        versionName = "2.17.3"

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    signingConfigs {
        getByName("debug") {
            storeFile = file("sophia-debug.jks")
            storePassword = "android"
            keyAlias = "sophia_debug"
            keyPassword = "android"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("debug")
        }
        debug {
            isDebuggable = true
            signingConfig = signingConfigs.getByName("debug")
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
                "**/liblitert-lm.so",
                "**/libLiteRt*.so",
                "**/libc++_shared.so",
                "**/libMNN*.so",
                "**/libomp.so",
            )
            excludes += setOf(
                "**/libQnnDsp*.so",
                "**/libQnnGpu.so",
                "**/libLiteRtCompilerPlugin_Qualcomm.so",
            )
            useLegacyPackaging = true
        }
    }
}

chaquopy {
    defaultConfig {
        version = "3.11"
        pip {
            install("yt-dlp")
            install("requests")
            install("numpy")
            install("pillow")
            install("sympy")
            install("beautifulsoup4")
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
    implementation("com.microsoft.onnxruntime:onnxruntime-android:1.20.0")
}
