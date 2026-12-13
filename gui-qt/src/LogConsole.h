#pragma once

#include <QLocalServer>
#include <QPointer>
#include <cstdio>

class QLocalSocket;
class QPlainTextEdit;

class LogConsole : public QObject {
public:
    explicit LogConsole(QObject *parent);
    static int follow(const QString &server);
    void open();
    void append(const QString &line);

private:
    void showFallback();
    std::FILE *terminal = nullptr;
    QLocalServer server;
    QPointer<QLocalSocket> client;
    QPlainTextEdit *fallback = nullptr;
    QStringList pending;
};
