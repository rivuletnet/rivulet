pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode = RepositoriesMode.FAIL_ON_PROJECT_REPOS
    repositories {
        // Maven Central has rate-limited this large Robolectric download on GitHub runners.
        if (providers.environmentVariable("GITHUB_ACTIONS").orNull == "true" &&
            providers.environmentVariable("GITHUB_WORKFLOW").orNull == "ci"
        ) {
            maven("https://maven-central.storage-download.googleapis.com/maven2/") {
                content {
                    includeModule("org.robolectric", "nativeruntime-dist-compat")
                    onlyForConfigurations("debugUnitTestRuntimeClasspath")
                }
            }
        }
        google()
        mavenCentral()
    }
}

rootProject.name = "rivulet-android"

include(":schema-gen", ":control", ":app")
