<!-- note: Infra/Kubernetes cluster.md -->
---
aliases: [k8s]
tags: [infra]
---
# Kubernetes cluster

The staging cluster runs on three nodes in Frankfurt.

## Upgrading the control plane
Drain one node at a time, then upgrade the kubelet. The whole rollout takes about forty minutes.

## Certificates
Certificates rotate every ninety days; the renewal job runs on Sunday night.
<!-- note: Infra/Postgres backups.md -->
# Postgres backups

Write-ahead logs are shipped to object storage every five minutes.

## Restoring a snapshot
Stop the application first, restore the base backup, then replay the logs up to the chosen time. The last drill took eighteen minutes.

## Retention
Daily backups are kept for thirty days and monthly ones for two years.
<!-- note: Infra/Incident 2026-09-14.md -->
# Incident 2026-09-14

The checkout page was down for 47 minutes because the connection pool was exhausted.

## Root cause
A background job opened a new database connection for every row and never closed it.

## Follow-up
Cap the pool per worker and alert when it is more than eighty percent full.
<!-- note: Infra/On-call handbook.md -->
---
aliases: [pager duty rota]
---
# On-call handbook

Shifts change on Monday at nine. Whoever is on call answers a page within ten minutes.

## Escalation
If nobody reacts within twenty minutes, phone the engineering manager.
<!-- note: Code/search_index_writer.md -->
# search_index_writer

The `search_index_writer` module batches documents and calls flush_segment when the buffer reaches 64 MB. The entry point is SearchIndexWriter::commitBatch.

## Known problems
mergePolicy picks segments that are too small after many deletes.
<!-- note: Code/Rate limiting.md -->
# Rate limiting

We use a token bucket per API key: 100 requests a minute with a burst of 20.

## Retry behaviour
Clients that receive a 429 wait with exponential backoff and random jitter.
<!-- note: Code/Git cheatsheet.md -->
# Git cheatsheet

## Undo the last commit
Run a soft reset to the parent: the changes stay staged.

## Find the commit that broke it
Bisect between a good and a bad revision, and let a script decide.

## Clean up branches
Prune the remote references, then delete merged branches.
<!-- note: Code/Error handling in Rust.md -->
# Error handling in Rust

Return a Result from libraries and keep panics for broken invariants. The question mark operator converts errors through From.

## Context
Attach the file name to an error where the file is opened, not where it is printed.
<!-- note: Code/Go.md -->
# Go

Goroutines are cheap, channels are for handing over ownership. Contexts carry deadlines.
<!-- note: Code/R.md -->
# R

Data frames, pipes and ggplot. I only use it for the yearly survey.
<!-- note: Code/SQL.md -->
# SQL

Window functions solve most of the reporting questions. Always check the query plan for a sequential scan.
<!-- note: Work/Budget.md -->
# Budget

The total for the year is 410,000 euros, of which salaries are 320,000.
<!-- note: Work/Budget 2025.md -->
# Budget 2025

The total for 2025 was 365,000 euros. We overspent on contractors.
<!-- note: Work/Budget archive.md -->
# Budget archive

Older budget files: budget 2022, budget 2023, budget 2024. Every budget was approved by the board.
<!-- note: Work/Hiring plan.md -->
# Hiring plan

Two backend engineers and one designer before the summer.

## Interview loop
A short call, a pairing exercise of ninety minutes and a conversation with the team. We decide within two days.

## Salary bands
Senior engineers are between 78,000 and 92,000 euros.
<!-- note: Work/Onboarding.md -->
# Onboarding

## First day
Laptop, badge and a lunch with the team. Nora shows the building.

## First week
Ship one small change to production and write down everything that was confusing.
<!-- note: Work/Meeting with Acme.md -->
# Meeting with Acme

Acme wants single sign-on before they renew. Their contract ends on 31 March.

## Decisions
We agreed on a discount of twelve percent for a two-year contract.
<!-- note: Work/Pricing decision.md -->
# Pricing decision

We chose per-seat pricing because customers could predict it. Usage-based pricing was rejected: nobody could estimate their invoice.
<!-- note: Work/Quarterly goals.md -->
---
aliases: [OKRs, objectives and key results]
---
# Quarterly goals

Cut the time to first value from nine days to three. Publish two customer stories.
<!-- note: Work/Brand guidelines.md -->
# Brand guidelines

## Colours
The primary colour is deep teal, hex 0F4C5C. Never put the logo on a photograph.

## Voice
Short sentences, no exclamation marks, and we never call users "folks".
<!-- note: Work/Retrospective.md -->
# Retrospective

What went well: the release was boring. What didn't: reviews waited for three days on average.
<!-- note: Home/Boiler.md -->
# Boiler

The boiler is a Vaillant ecoTEC, installed in 2019. The pressure should be between 1 and 1.5 bar.

## Annual service
The plumber is Henrik Solberg, 555-0142. He services it every October.
<!-- note: Home/Wi-Fi.md -->
# Wi-Fi

The router is in the hallway cupboard. The guest network is called Lighthouse.
<!-- note: Home/Insurance.md -->
# Insurance

The household policy covers water damage up to 50,000 euros. Claims must be filed within fourteen days.
<!-- note: Home/Bicycle repair.md -->
---
aliases: [bike maintenance]
---
# Bicycle repair

## Replacing the chain
Measure the wear first. A new chain on a worn cassette will skip.

## Tyre pressure
Around 4.5 bar for the city bike, 6 for the road bike.
<!-- note: Home/Houseplants.md -->
# Houseplants

Monstera likes bright, indirect light. Water it when the top of the soil is dry.

## Yellow leaves
Usually too much water, seldom too little.
<!-- note: Recipes/Sourdough bread.md -->
# Sourdough bread

Feed the starter the evening before. Mix flour, water and salt and let the dough rest for an hour.

## Baking
Bake in a cast-iron pot at 245 degrees: twenty minutes with the lid on, twenty-five without.
<!-- note: Recipes/Lentil soup.md -->
# Lentil soup

Fry an onion with cumin, add red lentils and stock, and finish with lemon juice.
<!-- note: Recipes/Crème brûlée.md -->
# Crème brûlée

Warm the cream with a vanilla pod, temper the yolks, and bake in a water bath. Burn the sugar just before serving.
<!-- note: Recipes/Pickled cucumbers.md -->
# Pickled cucumbers

Two parts vinegar, one part sugar, dill and mustard seeds. They keep for six weeks in the refrigerator.
<!-- note: Health/Sleep.md -->
# Sleep

No caffeine after two in the afternoon. The bedroom should be at 18 degrees.
<!-- note: Health/Knee injury.md -->
# Knee injury

The physiotherapist thinks it is the meniscus. Three sets of step-downs every other day.

## Running again
Start with one minute of running and two of walking, and stop when it swells.
<!-- note: Health/Vaccinations.md -->
# Vaccinations

Tetanus was last renewed in May 2021 and is good for ten years. Yellow fever is for life.
<!-- note: Travel/Lisbon.md -->
# Lisbon

We stayed in Alfama near the cathedral. Tram 28 is always full; walk instead.

## Food
Pastéis de nata at the bakery on Rua da Prata, grilled sardines in June.
<!-- note: Travel/Kyoto.md -->
# Kyoto

Visit Fushimi Inari at dawn, before the buses come. The night bus from Tokyo takes eight hours.
<!-- note: Travel/Packing list.md -->
# Packing list

Passport, charger, rain jacket, ear plugs. Leave the laptop at home.
<!-- note: Travel/Łódź weekend.md -->
# Łódź weekend

Piotrkowska street, the film museum and a cheap hotel in an old textile factory.
<!-- note: Travel/Night trains.md -->
# Night trains

The sleeper from Vienna to Venice leaves at 21:27. Book the couchette sixty days ahead.
<!-- note: Reading/Thinking, Fast and Slow.md -->
# Thinking, Fast and Slow

Kahneman describes two systems: one quick and automatic, one slow and effortful.

## Anchoring
An arbitrary number shifts the estimate, even when people know that it is arbitrary.
<!-- note: Reading/The Left Hand of Darkness.md -->
# The Left Hand of Darkness

Ursula Le Guin sends an envoy to a frozen planet whose people have no fixed gender.
<!-- note: Reading/Deep Work.md -->
# Deep Work

Cal Newport argues for long blocks without interruption. Schedule every minute, and quit social media if it doesn't pay its way.
<!-- note: Reading/Spaced repetition.md -->
---
aliases: [flashcards, SRS]
---
# Spaced repetition

Reviews at growing intervals beat cramming. Ten minutes a day is enough for two thousand cards.
<!-- note: People/Siobhán O'Brien.md -->
# Siobhán O'Brien

Met at the Dublin meetup. Works on compilers and plays the cello. Siobhán's birthday is 12 February.
<!-- note: People/Anna Müller.md -->
# Anna Müller

Lives in Zürich with two cats. Anna's daughter starts school in August.
<!-- note: People/Jonas Weber.md -->
# Jonas Weber

Former colleague, now at a robotics startup. Owes me a dinner.
<!-- note: Projects/Website redesign.md -->
---
aliases: [new homepage]
---
# Website redesign

## Scope
Landing page, pricing page and documentation. The blog stays as it is.

## Deadline
The new site goes live on 9 June, one week before the conference.
<!-- note: Projects/Mobile release.md -->
# Mobile release

The beta ships to two hundred testers through TestFlight. Crash-free sessions must be above 99.5 percent.
<!-- note: Projects/Data warehouse.md -->
# Data warehouse

Events land in a raw table, then hourly jobs build the reporting tables.

## Slow queries
Partition by day and cluster by customer: the revenue dashboard went from forty seconds to three.
<!-- note: Projects/Notebook app.md -->
# Notebook app

A weekend project: handwriting on a tablet, synced as vector files. Palm rejection is the hard part.
<!-- note: Projects/Greenhouse.md -->
# Greenhouse

Polycarbonate panels on a cedar frame, two metres by three. The automatic vent opens at 24 degrees.
<!-- note: Ideas/Newsletter.md -->
# Newsletter

Send e-mail once a month, never more. People unsubscribe when it becomes weekly.
<!-- note: Ideas/Podcast.md -->
# Podcast

Interviews with people who repair things: clocks, organs, boats. Episodes of thirty minutes.
<!-- note: Ideas/Time tracking.md -->
# Time tracking

I tried three timers and abandoned all of them. A paper list at the end of the day works better.
<!-- note: Finance/Tax return.md -->
# Tax return

Submit by 31 July. Home office is deductible at six euros a day, at most 210 days.

## Receipts
Scan receipts on the day they arrive; the paper fades.
<!-- note: Finance/Mortgage.md -->
# Mortgage

Fixed at 2.9 percent until 2031. We may repay five percent a year without a penalty.
<!-- note: Finance/Index funds.md -->
# Index funds

One world fund, bought monthly. Rebalancing once a year in January.
<!-- note: Sprachen/Projektplanung.md -->
# Projektplanung

Die Datenbankmigration beginnt im März. Danach folgen die Oberflächen und die Übersetzungen.

## Risiken
Der wichtigste Entwickler geht im Mai in Elternzeit.
<!-- note: Sprachen/Einkaufsliste.md -->
# Einkaufsliste

Brötchen, Käse, Äpfel und Spülmittel. Für den Kuchen noch Mandeln.
<!-- note: Sprachen/Réunion d'équipe.md -->
# Réunion d'équipe

L'équipe a choisi l'hébergement en Islande. Les développeurs préfèrent travailler le matin.

## Décisions
Nous arrêtons l'ancienne application à l'automne.
<!-- note: Sprachen/Recetas.md -->
# Recetas

Tortilla de patatas con cebolla. El niño prefiere las croquetas de jamón.
<!-- note: Sprachen/Wycieczka.md -->
# Wycieczka

Jedziemy w góry w październiku. Schronisko jest już zarezerwowane.
<!-- note: Sprachen/Дача.md -->
# Дача

Посадили яблони и вишни. Осенью нужно починить крышу.
<!-- note: 日本語/東京旅行.md -->
# 東京旅行

浅草寺を見てから、上野の国立博物館へ行きました。ホテルは新宿駅の近くです。

## 食べ物
築地で寿司を食べました。
<!-- note: 日本語/データベース設計.md -->
# データベース設計

顧客テーブルと注文テーブルを正規化する。インデックスは検索が遅いときだけ追加する。
<!-- note: 日本語/京都の東.md -->
# 京都の東

清水寺は京都の東にある。紅葉の季節はとても混む。
<!-- note: 中文/机器学习笔记.md -->
# 机器学习笔记

梯度下降需要合适的学习率。过拟合时可以增加正则化。
<!-- note: 中文/备份计划.md -->
# 备份计划

每天晚上自动备份数据到外部硬盘，每月检查一次恢复流程。
<!-- note: 中文/学习机器的历史.md -->
# 学习机器的历史

博物馆里有很多旧机器，孩子们可以学习它们的历史。
<!-- note: 한국어/여행 계획.md -->
# 여행 계획

부산에서 사흘 동안 머물고 해운대에서 수영을 한다. 기차표는 이미 예약했다.
<!-- note: 한국어/회의록.md -->
# 회의록

새로운 디자인을 금요일까지 검토하기로 했다. 예산은 다음 주에 결정한다.
<!-- note: ไทย/สูตรอาหาร.md -->
# สูตรอาหาร

ต้มยำกุ้งต้องใช้ตะไคร้ ใบมะกรูด และน้ำมะนาว
<!-- note: हिन्दी/बगीचा.md -->
# बगीचा

टमाटर के पौधे मार्च में लगाए। हर सुबह पानी देना है।
