from . import settings


class AppState:
    def __init__(self, path):
        s = settings.load(path)
        self.title = s["title"]
