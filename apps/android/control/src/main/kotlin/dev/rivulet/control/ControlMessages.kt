package dev.rivulet.control

/** Errors raised locally, before the core can supply a reason code. */
internal object ControlMessages {
    private fun message(zh: String, en: String, ru: String) = when (TextTable.language) {
        "ru" -> ru
        "en" -> en
        else -> zh
    }

    val noFiles get() = message("这种连接不能传文件", "This connection can’t transfer files", "Это подключение не поддерживает передачу файлов")
    val tooLarge get() = message("内核发来的消息太大", "Message from core too large", "Слишком большое сообщение от ядра")
    val closed get() = message("连接已关闭", "Connection closed", "Подключение закрыто")
    val disconnected get() = message("连接已断开", "Disconnected", "Связь прервана")
    val lostCore get() = message("与内核的连接断开了", "Lost connection to core", "Связь с ядром потеряна")
    fun timeout(method: String) = message("$method 超时", "$method timed out", "Истекло время ожидания $method")
    fun invalid(method: String, reason: String?) = message(
        "${method} 的返回无法解析：$reason", "Invalid response to $method: $reason", "Не удалось разобрать ответ на $method: $reason",
    )
}
