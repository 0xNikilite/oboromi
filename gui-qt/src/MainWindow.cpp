#include "MainWindow.h"
#include "RustBridge.h"
#include "Session.h"
#include "LogConsole.h"
#include "TextureDemo.h"

#include <QApplication>
#include <QButtonGroup>
#include <QCheckBox>
#include <QClipboard>
#include <QComboBox>
#include <QDesktopServices>
#include <QDialog>
#include <QDir>
#include <QFileDialog>
#include <QFileInfo>
#include <QFormLayout>
#include <QFontDatabase>
#include <QGridLayout>
#include <QHeaderView>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QLocale>
#include <QMenu>
#include <QMenuBar>
#include <QPainter>
#include <QMessageBox>
#include <QPushButton>
#include <QSettings>
#include <QSet>
#include <QSpinBox>
#include <QStackedWidget>
#include <QTimer>
#include <QTreeWidget>
#include <QUrl>
#include <QVBoxLayout>
#include <QtConcurrent/QtConcurrent>

namespace {

QLabel *label(const QString &text, const char *role = "muted") {
    auto *view = new QLabel(text);
    view->setTextFormat(Qt::PlainText);
    view->setObjectName(role);
    return view;
}

QVBoxLayout *column(QWidget *widget, int margin = 30) {
    auto *layout = new QVBoxLayout(widget);
    layout->setContentsMargins(margin, margin, margin, margin);
    layout->setSpacing(16);
    return layout;
}

class Cover final : public QLabel {
public:
    Cover() {
        QSizePolicy policy(QSizePolicy::Ignored, QSizePolicy::Preferred);
        policy.setHeightForWidth(true);
        setSizePolicy(policy);
        setMinimumHeight(154);
    }

    int heightForWidth(int width) const override { return width; }

    void paintEvent(QPaintEvent *) override {
        const auto art = pixmap();
        const auto target = art.size().scaled(size(), Qt::KeepAspectRatio);
        QPainter painter(this);
        painter.setRenderHint(QPainter::SmoothPixmapTransform);
        painter.drawPixmap(QRect(QPoint((width() - target.width()) / 2, 0), target), art);
    }
};

void showProperties(QWidget *parent, const Title &title) {
    QDialog dialog(parent);
    dialog.setWindowTitle("oboromi / Properties");
    dialog.setMinimumWidth(460);
    auto *form = new QFormLayout(&dialog);
    form->setContentsMargins(18, 18, 18, 18);
    form->setSpacing(12);
    auto add = [form](const QString &field, const QString &value) {
        if (value.isEmpty())
            return;
        auto *text = label(value, "value");
        text->setTextInteractionFlags(Qt::TextSelectableByMouse | Qt::TextSelectableByKeyboard);
        text->setWordWrap(true);
        form->addRow(label(field), text);
    };
    add("Title", title.name);
    add("Version", title.version);
    add("Publisher", title.publisher);
    add("Format", title.format);
    add("Program ID", title.programId);
    const QFileInfo file(title.path);
    if (file.isFile())
        add("Size", QLocale().formattedDataSize(file.size()));
    add("Path", QDir::toNativeSeparators(title.path));
    if (title.format == "ExeFS")
        add("RomFS", QDir::toNativeSeparators(QSettings().value(title.romfsKey()).toString()));
    auto *close = new QPushButton("Close");
    QObject::connect(close, &QPushButton::clicked, &dialog, &QDialog::accept);
    form->addRow(close);
    form->setAlignment(close, Qt::AlignRight);
    dialog.exec();
}

QColor colorForLine(const QString &line) {
    if (line.startsWith("Guest:"))
        return QColor("#f4f3fa");
    if (line.startsWith("Stopped:") || line.contains("FAIL"))
        return QColor("#ff8b79");
    if (line.startsWith("Guest returned") || line.startsWith("Guest exited") || line.contains("PASS"))
        return QColor("#8fe7ce");
    return QColor("#f4f3fa");
}

} // namespace

MainWindow::MainWindow(QWidget *parent) : QMainWindow(parent) {
    setWindowTitle("oboromi");
    setMinimumSize(840, 560);
    auto *central = new QWidget;
    auto *layout = column(central, 0);
    layout->setSpacing(0);
    auto *bar = new QFrame;
    bar->setObjectName("mast");
    auto *row = new QHBoxLayout(bar);
    row->setContentsMargins(0, 0, 4, 0);
    row->setSpacing(0);
    pages = new QStackedWidget;
    pages->addWidget(buildLibrary());
    pages->addWidget(buildTools());
    auto *nav = new QButtonGroup(this);
    for (const QString &text : {QString("&Library"), QString("&Tools")}) {
        auto *button = new QPushButton(text);
        button->setObjectName("nav");
        button->setCheckable(true);
        nav->addButton(button, nav->buttons().size());
        row->addWidget(button);
    }
    nav->button(0)->setChecked(true);
    connect(nav, &QButtonGroup::idClicked, pages, &QStackedWidget::setCurrentIndex);
    row->addStretch();
    auto *menu = new QMenuBar;
    menu->setNativeMenuBar(false);
    auto *file = menu->addMenu("&File");
    file->addAction("Open &file...", QKeySequence::Open, this, [this] { open(false); });
    file->addAction("Open &ExeFS...", QKeySequence("Ctrl+Shift+O"), this, [this] { open(true); });
    file->addAction("Choose &folder...", this, &MainWindow::chooseFolder);
    file->addAction("Refresh", QKeySequence("F5"), this, &MainWindow::scan);
    file->addAction("Run NRO demo", this, [this] { launch(Title::demo()); });
    file->addSeparator();
    file->addAction("&Quit", QKeySequence::Quit, this, &QWidget::close);
    console = new LogConsole(this);
    if (QSettings().value("consoleOnStartup", false).toBool())
        console->open();
    auto *settings = buildSettings();
    menu->addAction("&Settings", settings, &QDialog::open);
    auto *help = menu->addMenu("&Help");
    help->addAction("Source code", this, [] {
        QDesktopServices::openUrl(QUrl("https://github.com/0xNikilite/oboromi"));
    });
    help->addAction("About oboromi", this, [this] {
        QMessageBox::about(this, "oboromi", "Experimental Switch 2 emulator.\nGame rendering is in development.");
    });
    menu->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);
    row->addWidget(menu, 0, Qt::AlignVCenter);
    layout->addWidget(bar);
    layout->addWidget(pages, 1);
    setCentralWidget(central);
    bar->ensurePolished();
    const QSize viewport(1024, 576);
    resize(viewport.width(), viewport.height() + bar->sizeHint().height());

    auto *debounce = new QTimer(this);
    debounce->setSingleShot(true);
    connect(&watcher, &QFileSystemWatcher::directoryChanged, this, [debounce] { debounce->start(500); });
    connect(&watcher, &QFileSystemWatcher::fileChanged, this, [debounce] { debounce->start(500); });
    connect(debounce, &QTimer::timeout, this, &MainWindow::scan);
    connect(&scanner, &QFutureWatcher<LibraryScan>::finished, this, [this] {
        if (rescan) {
            rescan = false;
            scan();
            return;
        }
        const auto result = scanner.result();
        const auto watched = watcher.directories() + watcher.files();
        const QSet<QString> oldPaths(watched.begin(), watched.end());
        const QSet<QString> newPaths(result.watch.begin(), result.watch.end());
        const auto removed = oldPaths - newPaths;
        const auto added = newPaths - oldPaths;
        if (!removed.isEmpty())
            watcher.removePaths(removed.values());
        if (!added.isEmpty())
            watcher.addPaths(added.values());
        titles = result.titles;
        refresh->setEnabled(true);
        populate();
    });
    connect(&m_runWatcher, &QFutureWatcher<std::vector<std::string>>::finished, this, [this] {
        m_logList->clear();
        for (const auto &line : m_runWatcher.result()) {
            auto *item = new QListWidgetItem(QString::fromStdString(line), m_logList);
            item->setForeground(colorForLine(item->text()));
        }
        m_logList->scrollToBottom();
        setRunActive(false);
    });
    scan();
}

QWidget *MainWindow::buildWelcome() {
    auto *page = new QWidget;
    page->setFixedWidth(420);
    auto *layout = column(page, 20);
    layout->setSpacing(10);
    layout->addWidget(label("Your library is empty", "intro"), 0, Qt::AlignHCenter);
    auto *text = label("Choose a folder to add titles to your library.");
    text->setAlignment(Qt::AlignCenter);
    text->setWordWrap(true);
    layout->addWidget(text);
    return page;
}

QWidget *MainWindow::buildLibrary() {
    auto *page = new QWidget;
    page->setObjectName("library");
    auto *layout = new QHBoxLayout(page);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);
    auto *browser = new QWidget;
    auto *left = column(browser);
    auto *head = new QHBoxLayout;
    head->addWidget(label("library", "heading"));
    head->addStretch();
    refresh = new QPushButton("Refresh");
    auto *chooseLibrary = new QPushButton("Choose folder");
    chooseLibrary->setObjectName("accent");
    head->addWidget(refresh);
    head->addWidget(chooseLibrary);
    left->addLayout(head);
    welcome = buildWelcome();
    left->addWidget(welcome, 1, Qt::AlignCenter);
    search = new QLineEdit;
    search->setPlaceholderText("Search by title, ID or format");
    search->setClearButtonEnabled(true);
    left->addWidget(search);
    list = new QTreeWidget;
    list->setRootIsDecorated(false);
    list->setUniformRowHeights(true);
    list->setHeaderLabels({"TITLE", "FORMAT", "VERSION"});
    list->header()->setStretchLastSection(false);
    list->header()->setSectionResizeMode(0, QHeaderView::Stretch);
    list->setColumnWidth(1, 96);
    list->setColumnWidth(2, 128);
    list->setIconSize(QSize(36, 36));
    list->setSortingEnabled(true);
    list->sortItems(0, Qt::AscendingOrder);
    left->addWidget(list, 1);
    status = label({});
    status->setWordWrap(true);
    left->addWidget(status);
    layout->addWidget(browser, 2);

    panel = new QFrame;
    panel->hide();
    panel->setObjectName("detail");
    auto *right = column(panel, 0);
    right->setSpacing(0);
    cover = new Cover;
    right->addWidget(cover);
    auto *details = new QWidget;
    auto *body = column(details, 24);
    body->setSpacing(12);
    version = label({});
    name = label({}, "title");
    for (auto *text : {version, name}) {
        text->setWordWrap(true);
        text->setMinimumWidth(0);
        text->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
        body->addWidget(text);
    }
    romfs = new QPushButton;
    run = new QPushButton("Run title");
    run->setObjectName("run");
    body->addStretch();
    body->addWidget(romfs);
    body->addWidget(run);
    right->addWidget(details, 1);
    layout->addWidget(panel, 1);

    connect(chooseLibrary, &QPushButton::clicked, this, &MainWindow::chooseFolder);
    connect(refresh, &QPushButton::clicked, this, &MainWindow::scan);
    connect(search, &QLineEdit::textChanged, this, &MainWindow::populate);
    connect(list, &QTreeWidget::currentItemChanged, this, &MainWindow::showDetails);
    list->setContextMenuPolicy(Qt::CustomContextMenu);
    connect(list, &QTreeWidget::customContextMenuRequested, this, [this](const QPoint &pos) {
        auto *item = list->itemAt(pos);
        if (!item)
            return;
        list->setCurrentItem(item);
        const auto title = titles.at(item->data(0, Qt::UserRole).toInt());
        QMenu menu(this);
        auto *properties = menu.addAction("Properties...");
        if (menu.exec(list->viewport()->mapToGlobal(pos)) == properties)
            showProperties(this, title);
    });
    connect(list, &QTreeWidget::itemActivated, this, [this](QTreeWidgetItem *item) {
        launch(titles.at(item->data(0, Qt::UserRole).toInt()));
    });
    connect(run, &QPushButton::clicked, this, [this] {
        if (auto *item = list->currentItem())
            launch(titles.at(item->data(0, Qt::UserRole).toInt()));
    });
    connect(romfs, &QPushButton::clicked, this, [this] {
        auto *item = list->currentItem();
        if (!item)
            return;
        const auto key = titles.at(item->data(0, Qt::UserRole).toInt()).romfsKey();
        QSettings settings;
        if (settings.contains(key)) {
            settings.remove(key);
        } else {
            auto path = QFileDialog::getOpenFileName(this, "Attach matching RomFS", {}, "RomFS (*.romfs);;All files (*)");
            if (!path.isEmpty())
                settings.setValue(key, path);
        }
        showDetails();
    });
    return page;
}

void MainWindow::chooseFolder() {
    QSettings settings;
    auto *parent = QApplication::activeModalWidget();
    const auto path = QFileDialog::getExistingDirectory(parent ? parent : this,
                                                  "Choose library folder", settings.value("folder").toString());
    if (!path.isEmpty()) {
        settings.setValue("folder", path);
        scan();
    }
}

void MainWindow::scan() {
    QSettings settings;
    const auto path = settings.value("folder").toString();
    welcome->setVisible(path.isEmpty());
    search->setVisible(!path.isEmpty());
    list->setVisible(!path.isEmpty());
    refresh->setVisible(!path.isEmpty());
    if (folder->text() != QDir::toNativeSeparators(path)) {
        const QSignalBlocker block(search);
        search->clear();
        titles.clear();
        populate();
    }
    folder->setText(QDir::toNativeSeparators(path));
    folder->setToolTip(folder->text());
    if (scanner.isRunning()) {
        rescan = true;
        return;
    }
    refresh->setEnabled(false);
    status->setText("Scanning...");
    scanner.setFuture(QtConcurrent::run(scanLibrary, path, settings.value("recursive", true).toBool()));
}

void MainWindow::populate() {
    const QSignalBlocker block(list);
    list->setSortingEnabled(false);
    list->clear();
    const auto query = search->text().trimmed();
    QTreeWidgetItem *selected = nullptr;
    for (int i = 0; i < titles.size(); ++i) {
        const auto &title = titles.at(i);
        if (!title.name.contains(query, Qt::CaseInsensitive) && !title.format.contains(query, Qt::CaseInsensitive) &&
            !title.programId.contains(query, Qt::CaseInsensitive))
            continue;
        auto *item = new QTreeWidgetItem(list, {title.name, title.format, title.version});
        item->setData(0, Qt::UserRole, i);
        item->setToolTip(0, title.path);
        if (!title.cover.isNull())
            item->setIcon(0, QIcon(QPixmap::fromImage(title.cover)));
        if (title.path == selection)
            selected = item;
    }
    list->setSortingEnabled(true);
    const int count = list->topLevelItemCount();
    list->setCurrentItem(selected ? selected : list->topLevelItem(0));
    if (!welcome->isHidden())
        status->setText("game rendering is in development.");
    else if (!QDir(QSettings().value("folder").toString()).exists())
        status->setText("Folder unavailable. Reconnect the drive or choose a different folder.");
    else if (!count && !query.isEmpty())
        status->setText("No matches. Try another title or format.");
    else if (!count)
        status->setText("Choose a folder with NUP or NRO files, or extracted ExeFS directories.");
    else
        status->setText(QString("%1 %2   /   Double-click to run").arg(count).arg(count == 1 ? "title" : "titles"));
    showDetails();
}

void MainWindow::showDetails() {
    auto *item = list->currentItem();
    panel->setVisible(item != nullptr);
    if (!item)
        return;

    const auto &title = titles.at(item->data(0, Qt::UserRole).toInt());
    selection = title.path;
    QPixmap art = QPixmap::fromImage(title.cover);
    if (art.isNull())
        art.load(":/oboromi_logo.png");
    cover->setPixmap(art);
    version->setText(title.version);
    version->setVisible(!title.version.isEmpty());
    name->setText(name->fontMetrics().elidedText(title.name, Qt::ElideRight, 500));
    name->setToolTip(title.name);
    const auto image = QSettings().value(title.romfsKey()).toString();
    romfs->setVisible(title.format == "ExeFS");
    romfs->setText(image.isEmpty() ? "Attach RomFS" : "Detach RomFS");
    romfs->setToolTip(image);
}

void MainWindow::launch(const Title &title) {
    Session session(title, this, console);
    session.exec();
}

void MainWindow::open(bool directory) {
    const auto path = directory ? QFileDialog::getExistingDirectory(this, "Open ExeFS")
                                : QFileDialog::getOpenFileName(this, "Open game or homebrew", {}, "Games and homebrew (*.nup *.NUP *.nro *.NRO)");
    if (path.isEmpty())
        return;
    const auto title = Title::fromPath(path);
    if (title.format.isEmpty()) {
        QMessageBox::warning(this, "Cannot open title", "Select a valid NUP v1 game, NRO or extracted ExeFS. Update-only packages need a base game.");
        return;
    }
    launch(title);
}

QDialog *MainWindow::buildSettings() {
    auto *page = new QDialog(this);
    page->setWindowTitle("oboromi / Settings");
    page->setObjectName("settings");
    page->setMinimumWidth(510);
    auto *layout = new QGridLayout(page);
    layout->setContentsMargins(14, 14, 14, 14);
    layout->setHorizontalSpacing(10);
    layout->setVerticalSpacing(12);
    layout->setColumnStretch(1, 1);

    folder = new QLineEdit;
    folder->setReadOnly(true);
    folder->setPlaceholderText("No folder selected");
    folder->setAccessibleName("Library folder");
    auto *choose = new QPushButton("Browse...");
    connect(choose, &QPushButton::clicked, this, &MainWindow::chooseFolder);
    layout->addWidget(new QLabel("Library folder"), 0, 0);
    layout->addWidget(folder, 0, 1);
    layout->addWidget(choose, 0, 2);

    QSettings settings;
    auto *recursive = new QCheckBox("Include subfolders");
    recursive->setChecked(settings.value("recursive", true).toBool());
    connect(recursive, &QCheckBox::toggled, this, [this](bool on) {
        QSettings().setValue("recursive", on);
        scan();
    });
    layout->addWidget(recursive, 1, 1, 1, 2);

    auto *timeout = new QSpinBox;
    timeout->setRange(1, 3600);
    timeout->setSuffix(" seconds");
    timeout->setValue(settings.value("timeout", 60).toInt());
    timeout->setAccessibleName("NUP / ExeFS timeout");
    connect(timeout, &QSpinBox::valueChanged, this, [](int value) { QSettings().setValue("timeout", value); });
    layout->addWidget(new QLabel("NUP / ExeFS timeout"), 2, 0);
    layout->addWidget(timeout, 2, 1, Qt::AlignLeft);

    auto *startup = new QCheckBox("Open console on startup");
    startup->setChecked(settings.value("consoleOnStartup", false).toBool());
    connect(startup, &QCheckBox::toggled, this, [](bool on) { QSettings().setValue("consoleOnStartup", on); });
    layout->addWidget(startup, 3, 1, 1, 2);
    auto *logs = new QComboBox;
    logs->addItems({"All logs", "Guest output", "Errors only"});
    logs->setCurrentIndex(qBound(0, settings.value("logFilter", 0).toInt(), 2));
    connect(logs, &QComboBox::currentIndexChanged, this, [](int index) { QSettings().setValue("logFilter", index); });
    layout->addWidget(new QLabel("Console output"), 4, 0);
    layout->addWidget(logs, 4, 1);
    auto *show = new QPushButton("Open console");
    connect(show, &QPushButton::clicked, console, &LogConsole::open);
    layout->addWidget(show, 4, 2);

    auto *done = new QPushButton("Close");
    done->setDefault(true);
    connect(done, &QPushButton::clicked, page, &QDialog::accept);
    layout->addWidget(done, 5, 2);
    page->setFixedHeight(layout->sizeHint().height());
    return page;
}

QWidget *MainWindow::buildTools() {
    auto *central = new QWidget;
    auto *layout = column(central);
    layout->addWidget(label("tools", "heading"));
    auto *buttons = new QHBoxLayout();
    buttons->setSpacing(8);
    m_cpuButton = new QPushButton("Run CPU Tests", central);
    m_gpuButton = new QPushButton("Run GPU Tests", central);
    connect(m_cpuButton, &QPushButton::clicked, this, &MainWindow::onRunCpuTestsClicked);
    connect(m_gpuButton, &QPushButton::clicked, this, &MainWindow::onRunGpuTestsClicked);
    auto *textureButton = new QPushButton("Texture demo", central);
    connect(textureButton, &QPushButton::clicked, this, [this] { showTextureDemo(this); });
    buttons->addWidget(m_cpuButton);
    buttons->addWidget(m_gpuButton);
    buttons->addWidget(textureButton);
    buttons->addStretch();
    layout->addLayout(buttons);
    layout->addWidget(label("OUTPUT", "eyebrow"));
    auto *outputPanel = new QFrame(central);
    outputPanel->setObjectName("outputPanel");
    auto *outputLayout = new QVBoxLayout(outputPanel);
    outputLayout->setContentsMargins(8, 8, 8, 8);
    outputLayout->setSpacing(6);

    m_logList = new QListWidget(outputPanel);
    m_logList->setObjectName("output");
    m_logList->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
    m_logList->setSelectionMode(QAbstractItemView::NoSelection);
    m_logList->setFocusPolicy(Qt::NoFocus);
    outputLayout->addWidget(m_logList, /*stretch=*/1);

    m_copyButton = new QPushButton("copy results", outputPanel);
    m_copyButton->setObjectName("copyResults");
    m_copyButton->setEnabled(false);
    connect(m_copyButton, &QPushButton::clicked, this, [this] {
        QStringList lines;
        lines.reserve(m_logList->count());
        for (int row = 0; row < m_logList->count(); ++row)
            lines.append(m_logList->item(row)->text());
        QGuiApplication::clipboard()->setText(lines.join('\n'));
    });
    outputLayout->addWidget(m_copyButton, 0, Qt::AlignLeft);
    layout->addWidget(outputPanel, /*stretch=*/1);
    return central;
}

void MainWindow::setRunActive(bool active) {
    m_cpuButton->setEnabled(!active);
    m_gpuButton->setEnabled(!active);
    m_copyButton->setEnabled(!active);
}

void MainWindow::startRun(QFuture<std::vector<std::string>> future, const QString &message) {
    setRunActive(true);
    m_logList->clear();
    m_logList->addItem(message);
    m_logList->addItem("Running...");
    m_runWatcher.setFuture(future);
}

void MainWindow::onRunCpuTestsClicked() {
    startRun(QtConcurrent::run(RustBridge::runCpuTests), "A64 tests with rapid");
}

void MainWindow::onRunGpuTestsClicked() {
    startRun(QtConcurrent::run(RustBridge::runGpuTests), "GPU command and shader tests");
}
