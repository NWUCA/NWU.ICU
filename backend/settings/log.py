import logging

import telebot
from django.conf import settings


class TelegramBotHandler(logging.Handler):
    def __init__(self, send_timeout=None):
        super().__init__()
        self.send_timeout = send_timeout
        # Send-only clients have no update handlers. Each default pool would
        # otherwise keep two waiting threads alive after this handler is gone.
        self.bot = telebot.TeleBot(settings.TELEGRAM_BOT_API_TOKEN, threaded=False)
        telebot.apihelper.RETRY_ON_ERROR = True

    def emit(self, record):
        msg = self.format(record)

        # Telegram 限制单条消息的长度, 有必要进行切片发送
        MAX_LENGTH = 4000
        for s in [msg[i : i + MAX_LENGTH] for i in range(0, len(msg), MAX_LENGTH)]:
            self.bot.send_message(settings.TELEGRAM_CHAT_ID, s, timeout=self.send_timeout)
