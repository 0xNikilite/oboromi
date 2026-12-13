#include "LogConsole.h"

#include <QApplication>
#include <QFontDatabase>
#include <QLocalSocket>
#include <QPlainTextEdit>
#include <QProcess>
#include <QSettings>
#include <QStandardPaths>
#include <QTimer>
#include <QUuid>
#ifdef Q_OS_WIN
#include <io.h>
#else
#include <unistd.h>
#endif
#include <utility>

namespace {

bool isTerminal(std::FILE *stream) {
#ifdef Q_OS_WIN
    return _isatty(_fileno(stream)) != 0;
#else
    return isatty(fileno(stream)) != 0;
#endif
}

bool launchTerminal(const QString &server) {
#ifdef Q_OS_LINUX
    const auto config = QStandardPaths::locate(QStandardPaths::GenericConfigLocation, "kdeglobals");
    QString terminal = QStandardPaths::findExecutable("xdg-terminal-exec");
    QStringList args;
    if (terminal.isEmpty()) {
        if (!config.isEmpty())
            terminal = QSettings(config, QSettings::IniFormat).value("TerminalApplication").toString();
        if (terminal.isEmpty())
            terminal = qEnvironmentVariable("TERMINAL", "x-terminal-emulator");
        args << (terminal.endsWith("gnome-terminal") ? "--" : "-e");
    }
    args << QCoreApplication::applicationFilePath() << "--console" << server;
    return QProcess::startDetached(terminal, args);
#else
    Q_UNUSED(server)
    return false;
#endif
}

}

LogConsole::LogConsole(QObject *parent) : QObject(parent) {
    if (isTerminal(stdout))
        terminal = stdout;
    else if (isTerminal(stderr))
        terminal = stderr;

    server.setSocketOptions(QLocalServer::UserAccessOption);
    connect(&server, &QLocalServer::newConnection, this, [this] {
        client = server.nextPendingConnection();
        server.close();
        connect(client, &QLocalSocket::disconnected, client, &QObject::deleteLater);
        for (const auto &line : std::exchange(pending, {}))
            append(line);
    });
}

void LogConsole::open() {
    if (terminal || client || server.isListening())
        return;
    if (fallback) {
        fallback->show();
        fallback->raise();
        return;
    }
    const auto name = "oboromi-" + QUuid::createUuid().toString(QUuid::WithoutBraces);
    if (server.listen(name) && launchTerminal(name)) {
        QTimer::singleShot(5000, this, [this] {
            if (server.isListening()) {
                server.close();
                showFallback();
            }
        });
        return;
    }
    server.close();
    showFallback();
}

void LogConsole::showFallback() {
    fallback = new QPlainTextEdit;
    fallback->setAttribute(Qt::WA_QuitOnClose, false);
    fallback->setWindowTitle("oboromi / console");
    fallback->resize(760, 420);
    fallback->setReadOnly(true);
    fallback->setMaximumBlockCount(4000);
    fallback->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
    connect(this, &QObject::destroyed, fallback, &QObject::deleteLater);
    fallback->show();
    for (const auto &line : std::exchange(pending, {}))
        append(line);
}

void LogConsole::append(const QString &line) {
    if (fallback) {
        fallback->appendPlainText(line);
    } else if (terminal || (client && client->bytesToWrite() < 1024 * 1024)) {
        auto safe = line;
        for (auto &ch : safe)
            if (ch.category() == QChar::Other_Control && ch != '\t')
                ch = QChar::ReplacementCharacter;
        const auto bytes = safe.toUtf8() + '\n';
        if (terminal) {
            std::fwrite(bytes.constData(), 1, bytes.size(), terminal);
            std::fflush(terminal);
        } else {
            client->write(bytes);
        }
    } else if (server.isListening() && pending.size() < 4000) {
        pending.append(line);
    }
}

int LogConsole::follow(const QString &server) {
    QLocalSocket stream;
    stream.connectToServer(server, QIODevice::ReadOnly);
    if (!stream.waitForConnected(5000))
        return 1;
    while (stream.bytesAvailable() || stream.waitForReadyRead(-1)) {
        const auto data = stream.readAll();
        std::fwrite(data.constData(), 1, data.size(), stdout);
        std::fflush(stdout);
    }
    return 0;
}
