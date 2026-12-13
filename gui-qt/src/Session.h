#pragma once

#include <QWidget>
#include <QProcess>

struct Title;
class LogConsole;
class QProgressBar;
class QPlainTextEdit;
class QPushButton;
class QLabel;

class Session : public QWidget {
    Q_OBJECT

public:
    Session(const Title &title, QWidget *parent, LogConsole *console = nullptr);
    ~Session() override;
    static int runGuest(const QStringList &args);

signals:
    void backRequested();

private:
    void start();
    void readOutput();
    void finished(const QString &status, bool processError = false);

    QProcess process;
    LogConsole *console;
    QProgressBar *progress;
    int filter;
    QString error;
    QPlainTextEdit *output;
    QLabel *state;
    QPushButton *restart;
    QPushButton *stop;
    bool stopped = false;
};
