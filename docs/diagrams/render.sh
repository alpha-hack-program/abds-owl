#!/bin/bash

excalidraw render $1 --scale 3 --transparent --out $1.png
excalidraw render $1 --transparent --out $1.svg
