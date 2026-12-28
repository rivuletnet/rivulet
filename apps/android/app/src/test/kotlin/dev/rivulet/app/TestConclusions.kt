package dev.rivulet.app

import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionEnded
import dev.rivulet.control.RivuletJson
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** A conclusion as the kernel sends it, keyed `kind:object:name`. */
fun conclusion(
    kind: String, objectKind: String, name: String, args: Map<String, String> = emptyMap(), level: String = "needs_you",
    buttons: List<String> = emptyList(), since: Long = 1, scope: String = "device",
): Conclusion = RivuletJson.decodeFromJsonElement(Conclusion.serializer(), json(kind, objectKind, name, args, level, buttons, since, scope))

/** [c] ended as [ended]. */
fun ended(c: Conclusion, ended: String = "recovered", at: Long = c.sinceMs + 1): ConclusionEnded = RivuletJson.decodeFromJsonElement(
    ConclusionEnded.serializer(),
    JsonObject(
        RivuletJson.encodeToJsonElement(Conclusion.serializer(), c) as JsonObject +
            mapOf("ended" to JsonPrimitive(ended), "ended_ms" to JsonPrimitive(at)),
    ),
)

private fun json(
    kind: String, objectKind: String, name: String, args: Map<String, String>, level: String, buttons: List<String>, since: Long, scope: String,
) = JsonObject(
    mapOf(
        "key" to JsonPrimitive("$kind:$objectKind:$name"),
        "kind" to JsonPrimitive(kind),
        "object" to JsonObject(mapOf("kind" to JsonPrimitive(objectKind), "name" to JsonPrimitive(name))),
        "level" to JsonPrimitive(level),
        "scope" to JsonPrimitive(scope),
        "evidence" to JsonObject(mapOf("count" to JsonPrimitive(1), "first_ms" to JsonPrimitive(since), "last_ms" to JsonPrimitive(since))),
        "text" to JsonPrimitive("conclusion.$kind"),
        "since_ms" to JsonPrimitive(since),
        "args" to JsonObject(args.mapValues { JsonPrimitive(it.value) }),
        "buttons" to JsonArray(buttons.map(::JsonPrimitive)),
    ),
)
