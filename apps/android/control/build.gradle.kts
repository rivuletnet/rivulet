plugins {
    alias(libs.plugins.kotlin.jvm)
    alias(libs.plugins.kotlin.serialization)
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_21
    }
}

java {
    sourceCompatibility = JavaVersion.VERSION_21
    targetCompatibility = JavaVersion.VERSION_21
}

dependencies {
    api(libs.serialization.json)
    api(libs.coroutines.core)
    testImplementation(libs.junit)
    testImplementation(libs.coroutines.test)
}

tasks.test {
    // Tests read the schema and fixtures from the repository; a change of them runs the tests again.
    systemProperty("rivulet.repo", rootDir.resolve("../..").canonicalPath)
    listOf("apps/fixtures", "crates/control/schema", "apps/macos/Tests/RivuletControlTests/Fixtures").forEach { inputs.dir(rootDir.resolve("../../$it")).withPathSensitivity(PathSensitivity.RELATIVE) }
}
