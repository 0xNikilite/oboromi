#pragma once

#include <QDialog>
#include <QProcess>

struct Title;
class LogConsole;
class QProgressBar;
class QPlainTextEdit;
class QPushButton;
class QLabel;

class Session : public QDialog {
public:
    Session(const Title &title, QWidget *parent, LogConsole *console = nullptr);
    static int runGuest(const QStringList &args);

private:
    void start();
    void readOutput();
    void finished(const QString &status, bool processError = false);
    void reject() override;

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
