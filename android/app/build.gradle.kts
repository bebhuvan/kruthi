import java.util.Properties

plugins {
    id("com.android.application")
}

// The release key stays out of git. Without this file a release still builds, unsigned.
val keystoreFile = rootProject.file("keystore.properties")
val keystore = Properties().apply {
    if (keystoreFile.isFile) keystoreFile.inputStream().use { load(it) }
}

fun keystoreValue(name: String): String =
    keystore.getProperty(name) ?: throw GradleException("keystore.properties has no $name")

android {
    namespace = "io.github.bebhuvan.kruthi"
    compileSdk = 36
    // Built beforehand by packaging/android/build-native.sh.
    ndkVersion = System.getenv("KRUTHI_NDK_VERSION") ?: "29.0.14206865"

    defaultConfig {
        applicationId = "io.github.bebhuvan.kruthi"
        minSdk = 26
        targetSdk = 36
        // Each build that is given out needs a higher number than the one before.
        versionCode = (System.getenv("KRUTHI_VERSION_CODE") ?: "1").toInt()
        versionName = "0.1.0"
    }

    signingConfigs {
        // For test builds only. The key is public, so it says nothing about who made a build.
        // It is here so that a new test build can replace the one before it.
        create("test") {
            storeFile = file("test-key.p12")
            storePassword = "kruthi-test"
            keyAlias = "test"
            keyPassword = "kruthi-test"
            storeType = "PKCS12"
        }
        if (keystoreFile.isFile) {
            create("release") {
                storeFile = rootProject.file(keystoreValue("storeFile"))
                storePassword = keystoreValue("storePassword")
                keyAlias = keystoreValue("keyAlias")
                keyPassword = keystoreValue("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
        }
        // What people try out: as fast as a release, and installed beside it.
        create("beta") {
            initWith(getByName("release"))
            applicationIdSuffix = ".beta"
            versionNameSuffix = "-beta"
            signingConfig = signingConfigs.getByName("test")
            matchingFallbacks += "release"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    lint {
        warningsAsErrors = false
        abortOnError = true
    }
}
